#include "grass.h"
#include "vgfx.h"

#include <coreinit/cache.h>
#include <coreinit/memdefaultheap.h>
#include <gx2/mem.h>
#include <gx2r/buffer.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>

#define PATCH 32.0f            // render units across a patch (half a Skyrim cell)
#define DISTANCE 52.0f         // grass is drawn this far out (~47 m)
#define MIN_SPACING 1.2f       // densest: one candidate clump per 1.2 x 1.2 units
#define SIDE_STEPS 27          // PATCH / MIN_SPACING, rounded up
#define MAX_PATCHES 24
#define MAX_BATCHES 8          // materials per patch
#define MAX_PATCH_VERTS 48000
#define MAX_CLUMPS (SIDE_STEPS * SIDE_STEPS)
#define VERTEX_SIZE 28

typedef struct {
   uint32_t material;
   GX2RBuffer vertices;
   uint32_t *indices;
   uint32_t indexCount;
} Batch;

typedef struct {
   int used;
   int32_t px, pz;
   uint32_t lastNeeded;
   float centre[3], radius;
   uint32_t clumps, batchCount;
   Batch batches[MAX_BATCHES];
   int fresh;   // built on another core: the GPU's caches still to be told (on the graphics core)
} Patch;

// Grass is built on core 2 while core 1 drives the GPU, so a patch that is replaced cannot
// be freed at once (the GPU may still be drawing it from the last two frames) and must never
// be waited for (waiting on the GPU from another core froze the game for up to a second).
// Its buffers rest here and are freed a few frames later.
#define GRAVEYARD 64
typedef struct {
   Batch batch;
   uint32_t frame;
} Grave;

static float gSpacing = MIN_SPACING; // 0: no grass

void grass_set_spacing(float spacing) { gSpacing = spacing <= 0 ? 0 : spacing < MIN_SPACING ? MIN_SPACING : spacing; }

typedef struct {
   float x, y, z, sinYaw, cosYaw, scale;
   uint32_t model;
} Clump;

static struct {
   Patch patches[MAX_PATCHES];
   Grave graves[GRAVEYARD];
   uint32_t graveCount;
   uint32_t frame, drawn;
   Clump clumps[MAX_CLUMPS];
} g;

void grass_init(void) { memset(&g, 0, sizeof(g)); }

static uint32_t hash(uint32_t x)
{
   x ^= x >> 16; x *= 0x7feb352dU; x ^= x >> 15; x *= 0x846ca68bU; x ^= x >> 16;
   return x;
}

static float rnd(uint32_t *state) // 0..1
{
   *state = hash(*state + 0x9e3779b9U);
   return (float)(*state >> 8) / 16777216.0f;
}

static void free_batch(Batch *b)
{
   if (b->vertices.buffer) GX2RDestroyBufferEx(&b->vertices, 0);
   if (b->indices) MEMFreeToDefaultHeap(b->indices);
   memset(b, 0, sizeof(*b));
}

// Retires a patch's buffers (any core): freed by grass_draw once the GPU is surely done.
static void free_patch(Patch *p)
{
   for (uint32_t b = 0; b < p->batchCount; b++) {
      if (g.graveCount < GRAVEYARD) {
         g.graves[g.graveCount++] = (Grave){p->batches[b], vgfx_frame_number()};
      } else {
         // Full (it never should be): leak this one rather than free it under the GPU.
      }
   }
   memset(p, 0, sizeof(*p));
}

static uint32_t read_index(const Objects *o, const ObjSubmesh *s, uint32_t i)
{
   const uint8_t *p = o->indices + s->indexOffset;
   return s->indexType ? ((const uint32_t *)p)[i] : ((const uint16_t *)p)[i];
}

// Vertices used by a submesh: the file stores index counts only.
static uint32_t vertex_count(const Objects *o, const ObjSubmesh *s)
{
   uint32_t top = 0;
   for (uint32_t i = 0; i < s->indexCount; i++) {
      uint32_t v = read_index(o, s, i);
      if (v > top) top = v;
   }
   return s->indexCount ? top + 1 : 0;
}

// Which grass (if any) grows at a spot, from the land textures painted there.
static int pick_rule(const Objects *o, const uint8_t layers[4], const uint8_t weights[4], float r)
{
   float sum = 0.0f;
   for (int k = 0; k < 4; k++) {
      if (!weights[k]) continue;
      for (uint32_t i = 0; i < o->grassRuleCount; i++) {
         const GrassRule *rule = &o->grassRules[i];
         if (rule->layer != layers[k] || rule->density <= 0.0f) continue;
         sum += rule->density * (weights[k] / 255.0f);
         if (r < sum) return (int)i;
      }
   }
   return -1;
}

float grass_cover(const Terrain *t, const Objects *o, float x, float z)
{
   uint8_t layers[4], weights[4];
   if (!o || !terrain_paint(t, x, z, layers, weights)) return 0.0f;
   float cover = 0.0f;
   for (int k = 0; k < 4; k++) {
      if (!weights[k]) continue;
      for (uint32_t i = 0; i < o->grassRuleCount; i++)
         if (o->grassRules[i].layer == layers[k] && o->grassRules[i].density > 0.0f) {
            cover += weights[k] / 255.0f;
            break;
         }
   }
   return cover > 1.0f ? 1.0f : cover;
}

static void build_patch(Patch *p, int32_t px, int32_t pz, const Terrain *t, Objects *o)
{
   memset(p, 0, sizeof(*p));
   p->used = 1;
   p->px = px;
   p->pz = pz;
   uint32_t seed = hash((uint32_t)px * 73856093U ^ (uint32_t)pz * 19349663U);
   float lo = 1e9f, hi = -1e9f;
   uint32_t clumps = 0, verts = 0;
   int steps = (int)ceilf(PATCH / gSpacing);
   if (steps > SIDE_STEPS) steps = SIDE_STEPS;
   for (int sz = 0; sz < steps; sz++)
      for (int sx = 0; sx < steps; sx++) {
         float x = px * PATCH + (sx + rnd(&seed)) * gSpacing;
         float z = pz * PATCH + (sz + rnd(&seed)) * gSpacing;
         float pickR = rnd(&seed), yawR = rnd(&seed), scaleR = rnd(&seed);
         if (x >= (px + 1) * PATCH || z >= (pz + 1) * PATCH) continue;
         uint8_t layers[4], weights[4];
         if (!terrain_paint(t, x, z, layers, weights)) continue;
         int ri = pick_rule(o, layers, weights, pickR);
         if (ri < 0) continue;
         const GrassRule *rule = &o->grassRules[ri];
         float y = terrain_height(t, x, z);
         if (isnan(y)) continue;
         // Slope, from the land around the spot.
         float hx = terrain_height(t, x + 0.5f, z) - terrain_height(t, x - 0.5f, z);
         float hz = terrain_height(t, x, z + 0.5f) - terrain_height(t, x, z - 0.5f);
         if (isnan(hx) || isnan(hz)) continue;
         float slope = atanf(sqrtf(hx * hx + hz * hz)) * 57.29578f;
         if (slope < rule->minSlope || slope > rule->maxSlope) continue;
         float water = terrain_water(t, x, z);
         if (!isnan(water) && water > y - 0.1f) continue; // not under water
         // Not inside houses or under rocks: nothing walkable just above the ground.
         if (!isinf(objects_ground(o, x, z, y + 0.3f, y + 25.0f))) continue;

         const ObjModel *m = &o->models[rule->model];
         uint32_t mv = 0;
         for (uint32_t s = 0; s < m->submeshCount; s++) mv += vertex_count(o, &o->submeshes[m->firstSubmesh + s]);
         if (verts + mv > MAX_PATCH_VERTS) break;
         verts += mv;
         float yaw = yawR * 6.2831853f;
         Clump *c = &g.clumps[clumps++];
         c->x = x;
         c->y = y - 0.05f; // roots in the ground
         c->z = z;
         c->sinYaw = sinf(yaw);
         c->cosYaw = cosf(yaw);
         c->scale = 1.0f + scaleR * rule->heightRange;
         c->model = rule->model;
         if (y < lo) lo = y;
         if (y > hi) hi = y;
      }
   float half = PATCH * 0.5f;
   p->centre[0] = px * PATCH + half;
   p->centre[2] = pz * PATCH + half;
   p->centre[1] = clumps ? (lo + hi) * 0.5f : 0.0f;
   float hh = clumps ? (hi - lo) * 0.5f + 2.0f : 2.0f;
   p->radius = sqrtf(2.0f * half * half + hh * hh);
   p->clumps = clumps;
   if (!clumps) return; // remembered as empty, so it is not rebuilt

   // One batch per material: every clump's submeshes in that material, in world space.
   const uint8_t *src = (const uint8_t *)o->vertices.buffer;
   for (uint32_t pass = 0; pass < MAX_BATCHES; pass++) {
      // Find a material not batched yet.
      uint32_t material = 0xFFFFFFFFu;
      for (uint32_t i = 0; i < clumps && material == 0xFFFFFFFFu; i++) {
         const ObjModel *m = &o->models[g.clumps[i].model];
         for (uint32_t s = 0; s < m->submeshCount; s++) {
            uint32_t mat = o->submeshes[m->firstSubmesh + s].material, done = 0;
            for (uint32_t b = 0; b < p->batchCount; b++) done |= p->batches[b].material == mat;
            if (!done) { material = mat; break; }
         }
      }
      if (material == 0xFFFFFFFFu) break;
      uint32_t nv = 0, ni = 0;
      for (uint32_t i = 0; i < clumps; i++) {
         const ObjModel *m = &o->models[g.clumps[i].model];
         for (uint32_t s = 0; s < m->submeshCount; s++) {
            const ObjSubmesh *sub = &o->submeshes[m->firstSubmesh + s];
            if (sub->material != material) continue;
            nv += vertex_count(o, sub);
            ni += sub->indexCount;
         }
      }
      Batch *b = &p->batches[p->batchCount++];
      b->material = material;
      b->vertices.flags = GX2R_RESOURCE_BIND_VERTEX_BUFFER | GX2R_RESOURCE_USAGE_CPU_WRITE | GX2R_RESOURCE_USAGE_GPU_READ;
      b->vertices.elemSize = VERTEX_SIZE;
      b->vertices.elemCount = nv ? nv : 1;
      b->indices = MEMAllocFromDefaultHeapEx((ni ? ni : 1) * sizeof(uint32_t), GX2_INDEX_BUFFER_ALIGNMENT);
      if (!b->indices || !GX2RCreateBuffer(&b->vertices)) { // out of memory: just less grass
         if (b->indices) MEMFreeToDefaultHeap(b->indices);
         memset(b, 0, sizeof(*b));
         p->batchCount--;
         break;
      }
      // Written on this core and flushed to memory here; the GPU's own caches are told on the
      // graphics core when the patch is first drawn.
      uint8_t *dst = GX2RLockBufferEx(&b->vertices, GX2R_RESOURCE_DISABLE_CPU_INVALIDATE | GX2R_RESOURCE_DISABLE_GPU_INVALIDATE);
      uint32_t vbase = 0, k = 0;
      for (uint32_t i = 0; i < clumps; i++) {
         const Clump *c = &g.clumps[i];
         const ObjModel *m = &o->models[c->model];
         for (uint32_t s = 0; s < m->submeshCount; s++) {
            const ObjSubmesh *sub = &o->submeshes[m->firstSubmesh + s];
            if (sub->material != material) continue;
            uint32_t count = vertex_count(o, sub);
            for (uint32_t v = 0; v < count; v++) {
               const uint8_t *in = src + sub->vertexOffset + v * VERTEX_SIZE;
               uint8_t *out = dst + (vbase + v) * VERTEX_SIZE;
               float pos[3];
               memcpy(pos, in, 12);
               float wx = (pos[0] * c->cosYaw - pos[2] * c->sinYaw) * c->scale + c->x;
               float wz = (pos[0] * c->sinYaw + pos[2] * c->cosYaw) * c->scale + c->z;
               // Each blade stands on the ground under it, not on the clump's middle: a wide
               // clump on a slope or a bump would otherwise hang in the air on its low side.
               float ground = terrain_height(t, wx, wz);
               float wy = pos[1] * c->scale + (isnan(ground) ? c->y : ground - 0.05f);
               memcpy(out, &wx, 4);
               memcpy(out + 4, &wy, 4);
               memcpy(out + 8, &wz, 4);
               // Lit like the ground it grows from, so clumps never show dark undersides.
               out[12] = 0; out[13] = 127; out[14] = 0; out[15] = 0;
               memcpy(out + 16, in + 16, 12); // colour and UV
               // Darker at the roots, as Skyrim shades its grass: the blades grow out of the
               // ground instead of standing on it.
               float lift = pos[1] / 0.6f;
               float shade = 0.5f + 0.5f * (lift < 0.0f ? 0.0f : lift > 1.0f ? 1.0f : lift);
               for (int k = 0; k < 3; k++) out[16 + k] = (uint8_t)(out[16 + k] * shade);
            }
            for (uint32_t n = 0; n < sub->indexCount; n++) b->indices[k++] = vbase + read_index(o, sub, n);
            vbase += count;
         }
      }
      GX2RUnlockBufferEx(&b->vertices, GX2R_RESOURCE_DISABLE_CPU_INVALIDATE | GX2R_RESOURCE_DISABLE_GPU_INVALIDATE);
      DCFlushRange(dst, nv * VERTEX_SIZE);
      b->indexCount = k;
      DCFlushRange(b->indices, k * sizeof(uint32_t));
   }
   p->fresh = 1;
}

int grass_update(const Terrain *t, Objects *o, const float cam[3])
{
   g.frame++;
   if (!o->loaded || o->grassRuleCount == 0 || gSpacing <= 0) return 0;
   int32_t cx = (int32_t)floorf(cam[0] / PATCH), cz = (int32_t)floorf(cam[2] / PATCH);
   const int reach = (int)(DISTANCE / PATCH) + 1;
   int32_t bestX = 0, bestZ = 0;
   float bestD = 1e9f;
   for (int32_t pz = cz - reach; pz <= cz + reach; pz++)
      for (int32_t px = cx - reach; px <= cx + reach; px++) {
         float dx = (px + 0.5f) * PATCH - cam[0], dz = (pz + 0.5f) * PATCH - cam[2];
         float d = sqrtf(dx * dx + dz * dz) - PATCH * 0.7072f;
         if (d > DISTANCE) continue;
         if (terrain_cell_at(t, (px + 0.5f) * PATCH, (pz + 0.5f) * PATCH) < 0) continue;
         int found = 0;
         for (int i = 0; i < MAX_PATCHES; i++)
            if (g.patches[i].used && g.patches[i].px == px && g.patches[i].pz == pz) {
               g.patches[i].lastNeeded = g.frame;
               found = 1;
               break;
            }
         if (!found && d < bestD) {
            bestD = d;
            bestX = px;
            bestZ = pz;
         }
      }
   if (bestD > 1e8f) return 0;
   // A free slot, else the one needed longest ago (never one needed this frame).
   int slot = -1;
   uint32_t oldest = g.frame;
   for (int i = 0; i < MAX_PATCHES; i++) {
      if (!g.patches[i].used) { slot = i; break; }
      if (g.patches[i].lastNeeded < oldest) { oldest = g.patches[i].lastNeeded; slot = i; }
   }
   if (slot < 0) return 0;
   free_patch(&g.patches[slot]);
   build_patch(&g.patches[slot], bestX, bestZ, t, o);
   g.patches[slot].lastNeeded = g.frame;
   return 1;
}

void grass_draw(Objects *o, const void *frame, uint32_t frameSize, Mat4 viewProj, const float cam[3])
{
   g.drawn = 0;
   // Old patches the GPU has finished with (frames are at most two behind).
   uint32_t now = vgfx_frame_number();
   for (uint32_t i = 0; i < g.graveCount;) {
      if (now - g.graves[i].frame >= 3) {
         free_batch(&g.graves[i].batch);
         g.graves[i] = g.graves[--g.graveCount];
      } else {
         i++;
      }
   }
   // New patches: the GPU must not use stale cache lines from what was there before.
   for (int i = 0; i < MAX_PATCHES; i++) {
      Patch *p = &g.patches[i];
      if (!p->fresh) continue;
      for (uint32_t b = 0; b < p->batchCount; b++) {
         GX2Invalidate(GX2_INVALIDATE_MODE_ATTRIBUTE_BUFFER, p->batches[b].vertices.buffer,
                       p->batches[b].vertices.elemSize * p->batches[b].vertices.elemCount);
         GX2Invalidate(GX2_INVALIDATE_MODE_ATTRIBUTE_BUFFER, p->batches[b].indices, p->batches[b].indexCount * sizeof(uint32_t));
      }
      p->fresh = 0;
   }
   if (!o->loaded) return;
   float planes[6][4];
   frustum_planes(&viewProj, planes);
   int bound = 0;
   for (int i = 0; i < MAX_PATCHES; i++) {
      Patch *p = &g.patches[i];
      if (!p->used || !p->batchCount) continue;
      float dx = p->centre[0] - cam[0], dz = p->centre[2] - cam[2];
      if (sqrtf(dx * dx + dz * dz) - p->radius > DISTANCE) continue;
      if (!sphere_in_frustum(planes, p->centre, p->radius)) continue;
      if (!bound) {
         objects_begin_pass(o, frame, frameSize);
         bound = 1;
      }
      for (uint32_t b = 0; b < p->batchCount; b++)
         objects_draw_mesh(o, &o->materials[p->batches[b].material], &p->batches[b].vertices, p->batches[b].indices,
                           p->batches[b].indexCount);
      g.drawn += p->clumps;
   }
}

uint32_t grass_drawn(void) { return g.drawn; }

// Only with the GPU idle (leaving an area).
void grass_free(void)
{
   for (int i = 0; i < MAX_PATCHES; i++) {
      for (uint32_t b = 0; b < g.patches[i].batchCount; b++) free_batch(&g.patches[i].batches[b]);
   }
   for (uint32_t i = 0; i < g.graveCount; i++) free_batch(&g.graves[i].batch);
   memset(&g, 0, sizeof(g));
}
