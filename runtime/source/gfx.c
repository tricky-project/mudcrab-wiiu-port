#include "gfx.h"

#include <coreinit/cache.h>
#include <coreinit/memdefaultheap.h>
#include <coreinit/mutex.h>
#include <coreinit/thread.h>
#include <gx2r/buffer.h>
#include <stdlib.h>
#include <gx2/event.h>
#include <gx2/mem.h>
#include <gx2/surface.h>
#include <gx2/utils.h>
#include <string.h>

uint32_t be32(const uint8_t *p)
{
   return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | p[3];
}

float bef(const uint8_t *p)
{
   uint32_t u = be32(p);
   float f;
   memcpy(&f, &u, 4);
   return f;
}

static uint32_t level_dim(uint32_t d, uint32_t level)
{
   d >>= level;
   return d < 4 ? 4 : d;
}

uint32_t bc_level_bytes(uint32_t width, uint32_t height, uint32_t level, uint32_t blockBytes)
{
   return (level_dim(width, level) / 4) * (level_dim(height, level) / 4) * blockBytes;
}

static uint32_t block_bytes(GX2SurfaceFormat format)
{
   return format == GX2_SURFACE_FORMAT_UNORM_BC1 ? 8 : 16;
}

// Whether GX2 reports a compressed surface's pitch in 4x4 blocks or in texels. Decided once on a
// 512-texel-wide surface, where the two cannot be confused (128 blocks vs 512 texels).
static int pitch_in_blocks(GX2SurfaceFormat format)
{
   static int known = -1;
   if (known < 0) {
      GX2Surface probe;
      memset(&probe, 0, sizeof(probe));
      probe.dim = GX2_SURFACE_DIM_TEXTURE_2D;
      probe.width = 512;
      probe.height = 512;
      probe.depth = 1;
      probe.mipLevels = 1;
      probe.format = format;
      probe.aa = GX2_AA_MODE1X;
      probe.use = GX2_SURFACE_USE_TEXTURE;
      probe.tileMode = GX2_TILE_MODE_LINEAR_ALIGNED;
      GX2CalcSurfaceSizeAndAlignment(&probe);
      known = probe.pitch < 512;
   }
   return known;
}

// ---------------------------------------------------------------------------------------
// Loading on another core. GX2 commands (copies into tiled textures, GPU cache invalidation)
// may only be issued from the graphics core, so a loader thread prepares everything in memory
// and leaves the commands in a queue that the graphics core runs a few at a time (gfx_pump).

static OSThread *gLoader;
static OSMutex gQueueLock;
static int gQueueReady;

typedef struct {
   GX2Surface *dst;          // the texture's surface (its owner keeps it where it is)
   GX2Surface *staging;      // one linear surface per mip per slice
   uint32_t count, mips;
   uint32_t submitted;       // frame number its copies went to the GPU (0: not yet)
} CopyJob;

typedef struct {
   GX2InvalidateMode mode;
   void *ptr;
   uint32_t size;
} PendingInvalidate;

static CopyJob *gJobs;
static uint32_t gJobCount, gJobCap;
static PendingInvalidate *gInv;
static uint32_t gInvCount, gInvCap;

static void queue_init(void)
{
   if (!gQueueReady) {
      OSInitMutex(&gQueueLock);
      gQueueReady = 1;
   }
}

void gfx_set_loader_thread(OSThread *thread)
{
   queue_init();
   gLoader = thread;
}

int gfx_on_loader(void) { return gLoader && OSGetCurrentThread() == gLoader; }

void gfx_invalidate(GX2InvalidateMode mode, void *ptr, uint32_t size)
{
   if (!gfx_on_loader()) {
      GX2Invalidate(mode, ptr, size);
      return;
   }
   // The CPU's share (writing the cache back) here; the GPU's on the graphics core.
   if (mode & GX2_INVALIDATE_MODE_CPU) DCFlushRange(ptr, size);
   GX2InvalidateMode gpu = (GX2InvalidateMode)(mode & ~GX2_INVALIDATE_MODE_CPU);
   if (!gpu) return;
   OSLockMutex(&gQueueLock);
   if (gInvCount == gInvCap) {
      uint32_t cap = gInvCap ? gInvCap * 2 : 64;
      PendingInvalidate *n = realloc(gInv, cap * sizeof(*n));
      if (n) { gInv = n; gInvCap = cap; }
   }
   if (gInvCount < gInvCap) gInv[gInvCount++] = (PendingInvalidate){gpu, ptr, size};
   OSUnlockMutex(&gQueueLock);
}

void gfx_unlock_buffer(GX2RBuffer *buffer)
{
   if (!gfx_on_loader()) {
      GX2RUnlockBufferEx(buffer, 0);
      return;
   }
   GX2RUnlockBufferEx(buffer, GX2R_RESOURCE_DISABLE_GPU_INVALIDATE);
   gfx_invalidate(GX2_INVALIDATE_MODE_ATTRIBUTE_BUFFER, buffer->buffer, buffer->elemSize * buffer->elemCount);
}

static void run_job(CopyJob *j)
{
   for (uint32_t k = 0; k < j->count; k++) {
      GX2Invalidate(GX2_INVALIDATE_MODE_TEXTURE, j->staging[k].image, j->staging[k].imageSize);
      GX2CopySurface(&j->staging[k], 0, 0, j->dst, k % j->mips, k / j->mips);
   }
   GX2Invalidate(GX2_INVALIDATE_MODE_TEXTURE, j->dst->image, j->dst->imageSize);
   if (j->dst->mipmaps) GX2Invalidate(GX2_INVALIDATE_MODE_TEXTURE, j->dst->mipmaps, j->dst->mipmapSize);
}

static void free_job(CopyJob *j)
{
   for (uint32_t k = 0; k < j->count; k++)
      if (j->staging[k].image) MEMFreeToDefaultHeap(j->staging[k].image);
   free(j->staging);
}

uint32_t gfx_pump(uint32_t budget, uint32_t frame)
{
   if (!gQueueReady) return 0;
   OSLockMutex(&gQueueLock);
   for (uint32_t i = 0; i < gInvCount; i++) GX2Invalidate(gInv[i].mode, gInv[i].ptr, gInv[i].size);
   gInvCount = 0;
   uint32_t waiting = 0;
   for (uint32_t i = 0; i < gJobCount;) {
      CopyJob *j = &gJobs[i];
      if (!j->submitted) {
         if (budget) {
            run_job(j);
            j->submitted = frame ? frame : 1;
            budget--;
         } else {
            waiting++;
         }
         i++;
      } else if (frame - j->submitted >= 3) { // the GPU is surely done with the staging copies
         free_job(j);
         gJobs[i] = gJobs[--gJobCount];
      } else {
         i++;
      }
   }
   OSUnlockMutex(&gQueueLock);
   return waiting;
}

uint32_t gfx_pending(void)
{
   if (!gQueueReady) return 0;
   OSLockMutex(&gQueueLock);
   uint32_t n = gInvCount;
   for (uint32_t i = 0; i < gJobCount; i++) n += !gJobs[i].submitted;
   OSUnlockMutex(&gQueueLock);
   return n;
}

// Every mip of every slice goes through a small linear staging surface and GX2CopySurface, so
// GX2 does the tiling into the final texture.
const char *upload_bc_texture(GX2Texture *tex, GX2SurfaceDim dim, GX2SurfaceFormat format, uint32_t width,
                              uint32_t height, uint32_t depth, uint32_t mips, const uint8_t *data)
{
   if (mips == 0 || mips > 14) return "Texture has a bad mip count";
   const uint32_t bb = block_bytes(format);
   GX2Surface *s = &tex->surface;
   memset(tex, 0, sizeof(*tex));
   s->dim = dim;
   s->width = width;
   s->height = height;
   s->depth = depth;
   s->mipLevels = mips;
   s->format = format;
   s->aa = GX2_AA_MODE1X;
   s->use = GX2_SURFACE_USE_TEXTURE;
   s->tileMode = GX2_TILE_MODE_DEFAULT;
   GX2CalcSurfaceSizeAndAlignment(s);
   s->image = MEMAllocFromDefaultHeapEx(s->imageSize, s->alignment);
   s->mipmaps = s->mipmapSize ? MEMAllocFromDefaultHeapEx(s->mipmapSize, s->alignment) : NULL;
   if (!s->image || (s->mipmapSize && !s->mipmaps)) {
      free_texture(tex);
      return "Out of memory for textures";
   }
   // The GPU writes this memory (GX2CopySurface below), but it may still sit in the CPU's data
   // cache from whatever used it before (a file just read, a freed buffer). A dirty line written
   // back later lands on top of the texture as a 4x4-block smear of random colour: write the
   // cache back now, before the GPU fills it.
   DCFlushRange(s->image, s->imageSize);
   if (s->mipmaps) DCFlushRange(s->mipmaps, s->mipmapSize);
   tex->viewFirstMip = 0;
   tex->viewNumMips = mips;
   tex->viewFirstSlice = 0;
   tex->viewNumSlices = depth;
   tex->compMap = GX2_COMP_MAP(GX2_SQ_SEL_R, GX2_SQ_SEL_G, GX2_SQ_SEL_B, GX2_SQ_SEL_A);
   GX2InitTextureRegs(tex);

   // On the loader: a staging surface per mip per slice, copied later on the graphics core.
   // Otherwise one per mip, reused slice after slice.
   const int deferred = gfx_on_loader();
   uint32_t count = deferred ? mips * depth : mips;
   GX2Surface *staging = calloc(count, sizeof(GX2Surface));
   uint32_t *rowBytes = calloc(mips, sizeof(uint32_t));
   if (!staging || !rowBytes) {
      free(staging);
      free(rowBytes);
      free_texture(tex);
      return "Out of memory staging textures";
   }
   for (uint32_t k = 0; k < count; k++) {
      uint32_t level = k % mips;
      GX2Surface *st = &staging[k];
      st->dim = GX2_SURFACE_DIM_TEXTURE_2D;
      st->width = level_dim(width, level);
      st->height = level_dim(height, level);
      st->depth = 1;
      st->mipLevels = 1;
      st->format = format;
      st->aa = GX2_AA_MODE1X;
      st->use = GX2_SURFACE_USE_TEXTURE;
      st->tileMode = GX2_TILE_MODE_LINEAR_ALIGNED;
      GX2CalcSurfaceSizeAndAlignment(st);
      rowBytes[level] = (pitch_in_blocks(format) ? st->pitch : st->pitch / 4) * bb;
      st->image = MEMAllocFromDefaultHeapEx(st->imageSize, st->alignment);
      if (!st->image) {
         for (uint32_t l = 0; l < k; l++) MEMFreeToDefaultHeap(staging[l].image);
         free(staging);
         free(rowBytes);
         free_texture(tex);
         return "Out of memory staging textures";
      }
      memset(st->image, 0, st->imageSize);
   }

   const uint8_t *src = data;
   for (uint32_t slice = 0; slice < depth; slice++) {
      for (uint32_t level = 0; level < mips; level++) {
         GX2Surface *st = &staging[deferred ? slice * mips + level : level];
         uint32_t blocksPerRow = st->width / 4, rows = st->height / 4;
         for (uint32_t row = 0; row < rows; row++)
            memcpy((uint8_t *)st->image + row * rowBytes[level], src + row * blocksPerRow * bb, blocksPerRow * bb);
         src += bc_level_bytes(width, height, level, bb);
         DCFlushRange(st->image, st->imageSize);
         if (!deferred) {
            GX2Invalidate(GX2_INVALIDATE_MODE_TEXTURE, st->image, st->imageSize);
            GX2CopySurface(st, 0, 0, s, level, slice);
         }
      }
      if (!deferred) GX2DrawDone(); // the staging surfaces are reused for the next slice
   }
   free(rowBytes);
   if (deferred) {
      OSLockMutex(&gQueueLock);
      if (gJobCount == gJobCap) {
         uint32_t cap = gJobCap ? gJobCap * 2 : 256;
         CopyJob *n = realloc(gJobs, cap * sizeof(*n));
         if (n) { gJobs = n; gJobCap = cap; }
      }
      int queued = gJobCount < gJobCap;
      if (queued) gJobs[gJobCount++] = (CopyJob){s, staging, count, mips, 0};
      OSUnlockMutex(&gQueueLock);
      if (!queued) {
         CopyJob j = {s, staging, count, mips, 0};
         free_job(&j);
         free_texture(tex);
         return "Out of memory queueing textures";
      }
      return NULL;
   }
   for (uint32_t level = 0; level < mips; level++) MEMFreeToDefaultHeap(staging[level].image);
   free(staging);
   GX2Invalidate(GX2_INVALIDATE_MODE_TEXTURE, s->image, s->imageSize);
   if (s->mipmaps) GX2Invalidate(GX2_INVALIDATE_MODE_TEXTURE, s->mipmaps, s->mipmapSize);
   return NULL;
}

void free_texture(GX2Texture *tex)
{
   if (tex->surface.image) MEMFreeToDefaultHeap(tex->surface.image);
   if (tex->surface.mipmaps) MEMFreeToDefaultHeap(tex->surface.mipmaps);
   tex->surface.image = NULL;
   tex->surface.mipmaps = NULL;
}

#include <stdio.h>
#include <malloc.h>
#include <stdlib.h>

uint8_t *read_file_progress(const char *path, uint32_t *size, ProgressFn progress, float from, float to,
                            const char *status)
{
   FILE *f = fopen(path, "rb");
   if (!f) return NULL;
   fseek(f, 0, SEEK_END);
   long length = ftell(f);
   fseek(f, 0, SEEK_SET);
   if (length <= 0) {
      fclose(f);
      return NULL;
   }
   uint8_t *data = memalign(64, (size_t)length);
   if (!data) {
      fclose(f);
      return NULL;
   }
   const size_t chunk = 1 << 20;
   size_t done = 0;
   while (done < (size_t)length) {
      size_t want = (size_t)length - done < chunk ? (size_t)length - done : chunk;
      size_t got = fread(data + done, 1, want, f);
      if (got == 0) break;
      done += got;
      if (progress) progress(from + (to - from) * (float)done / (float)length, status);
   }
   fclose(f);
   if (done != (size_t)length) {
      free(data);
      return NULL;
   }
   *size = (uint32_t)length;
   return data;
}

// ---------------------------------------------------------------------------------------
// The shared texture store (texstore.bin and tex<N>.pak from wiiu-pack): textures that many
// packs use, kept once on the SD card. A pack's texture entry with the top bit of its alpha
// word set names one by number instead of carrying its blocks.

static struct {
   uint32_t count;
   uint32_t *file, *offset;
   char root[192];
   OSMutex lock;
   FILE *open;      // the pak file last read, kept open
   uint32_t openFile;
   int ready;
} gStore;

int texstore_open(const char *sdRoot)
{
   char path[256];
   snprintf(path, sizeof(path), "%s/wiiu/mudcrab/texstore.bin", sdRoot);
   uint32_t size = 0;
   uint8_t *d = read_file_progress(path, &size, NULL, 0, 0, NULL);
   if (!d) return 0;
   if (size >= 12 && memcmp(d, "MCTS", 4) == 0 && be32(d + 4) == 1) {
      uint32_t n = be32(d + 8);
      if (12 + (uint64_t)n * 16 <= size) {
         gStore.file = malloc((n ? n : 1) * sizeof(uint32_t));
         gStore.offset = malloc((n ? n : 1) * sizeof(uint32_t));
         if (gStore.file && gStore.offset) {
            for (uint32_t i = 0; i < n; i++) {
               gStore.file[i] = be32(d + 12 + i * 16);
               gStore.offset[i] = be32(d + 16 + i * 16);
            }
            gStore.count = n;
            snprintf(gStore.root, sizeof(gStore.root), "%s", sdRoot);
            OSInitMutex(&gStore.lock);
            gStore.ready = 1;
         }
      }
   }
   free(d);
   return gStore.ready;
}

const char *texstore_upload(GX2Texture *tex, uint32_t id, int alpha, uint32_t width, uint32_t height, uint32_t mips)
{
   if (!gStore.ready) return "The shared textures (texstore.bin) are missing: copy the whole pack to the SD card";
   if (id >= gStore.count) return "A texture is missing from the shared store: copy the whole pack again";
   if (mips == 0 || mips > 14) return "Texture has a bad mip count";
   uint32_t bytes = 0;
   for (uint32_t l = 0; l < mips; l++) bytes += bc_level_bytes(width, height, l, alpha ? 16 : 8);
   uint8_t *buf = malloc(bytes);
   if (!buf) return "Out of memory for textures";
   OSLockMutex(&gStore.lock);
   if (!gStore.open || gStore.openFile != gStore.file[id]) {
      if (gStore.open) fclose(gStore.open);
      char path[256];
      snprintf(path, sizeof(path), "%s/wiiu/mudcrab/tex%u.pak", gStore.root, (unsigned)gStore.file[id]);
      gStore.open = fopen(path, "rb");
      gStore.openFile = gStore.file[id];
   }
   int ok = gStore.open && fseek(gStore.open, (long)gStore.offset[id], SEEK_SET) == 0 &&
            fread(buf, 1, bytes, gStore.open) == bytes;
   OSUnlockMutex(&gStore.lock);
   const char *fail = ok ? upload_bc_texture(tex, GX2_SURFACE_DIM_TEXTURE_2D, alpha ? GX2_SURFACE_FORMAT_UNORM_BC3 : GX2_SURFACE_FORMAT_UNORM_BC1,
                                             width, height, 1, mips, buf)
                         : "A shared texture file (tex*.pak) is missing or short: copy the whole pack again";
   free(buf);
   return fail;
}
