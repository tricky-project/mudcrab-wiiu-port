#include "maptarget.h"

#include "vgfx.h"

#include <coreinit/memdefaultheap.h>
#include <gx2/clear.h>
#include <gx2/context.h>
#include <gx2/mem.h>
#include <gx2/registers.h>
#include <gx2/utils.h>
#include <gx2/texture.h>
#include <string.h>

const char *maptarget_init(MapTarget *m, uint32_t width, uint32_t height)
{
   memset(m, 0, sizeof(*m));
   m->width = width;
   m->height = height;
   GX2Surface *s = &m->colour.surface;
   s->use = GX2_SURFACE_USE_TEXTURE | GX2_SURFACE_USE_COLOR_BUFFER;
   s->dim = GX2_SURFACE_DIM_TEXTURE_2D;
   s->width = width;
   s->height = height;
   s->depth = 1;
   s->mipLevels = 1;
   s->format = GX2_SURFACE_FORMAT_UNORM_R8_G8_B8_A8;
   s->aa = GX2_AA_MODE1X;
   s->tileMode = GX2_TILE_MODE_DEFAULT;
   m->colour.viewNumSlices = 1;
   GX2CalcSurfaceSizeAndAlignment(s);
   GX2InitColorBufferRegs(&m->colour);
   s->image = MEMAllocFromDefaultHeapEx(s->imageSize, s->alignment);

   GX2Surface *d = &m->depth.surface;
   d->use = GX2_SURFACE_USE_DEPTH_BUFFER;
   d->dim = GX2_SURFACE_DIM_TEXTURE_2D;
   d->width = width;
   d->height = height;
   d->depth = 1;
   d->mipLevels = 1;
   d->format = GX2_SURFACE_FORMAT_FLOAT_R32;
   d->aa = GX2_AA_MODE1X;
   d->tileMode = GX2_TILE_MODE_DEFAULT;
   m->depth.viewNumSlices = 1;
   m->depth.depthClear = 1.0f;
   GX2CalcSurfaceSizeAndAlignment(d);
   GX2InitDepthBufferRegs(&m->depth);
   d->image = MEMAllocFromDefaultHeapEx(d->imageSize, d->alignment);
   if (!s->image || !d->image) {
      maptarget_free(m);
      return "Out of memory for the GamePad map";
   }
   GX2Invalidate(GX2_INVALIDATE_MODE_CPU, s->image, s->imageSize);
   GX2Invalidate(GX2_INVALIDATE_MODE_CPU, d->image, d->imageSize);

   m->texture.surface = *s;
   m->texture.surface.use = GX2_SURFACE_USE_TEXTURE;
   m->texture.viewNumMips = 1;
   m->texture.viewNumSlices = 1;
   m->texture.compMap = GX2_COMP_MAP(GX2_SQ_SEL_R, GX2_SQ_SEL_G, GX2_SQ_SEL_B, GX2_SQ_SEL_A);
   GX2InitTextureRegs(&m->texture);
   return NULL;
}

void maptarget_begin(MapTarget *m, float r, float g, float b)
{
   GX2ClearColor(&m->colour, r, g, b, 1.0f);
   GX2ClearDepthStencilEx(&m->depth, 1.0f, 0, GX2_CLEAR_FLAGS_DEPTH);
   GX2SetContextState(vgfx_drc_context_state()); // clearing changes GPU state
   GX2SetColorBuffer(&m->colour, GX2_RENDER_TARGET_0);
   GX2SetDepthBuffer(&m->depth);
   GX2SetViewport(0.0f, 0.0f, (float)m->width, (float)m->height, 0.0f, 1.0f);
   GX2SetScissor(0, 0, m->width, m->height);
}

void maptarget_end(MapTarget *m)
{
   GX2Invalidate(GX2_INVALIDATE_MODE_TEXTURE | GX2_INVALIDATE_MODE_COLOR_BUFFER, m->colour.surface.image,
                 m->colour.surface.imageSize);
   GX2ColorBuffer *screen = vgfx_drc_colour_buffer();
   GX2SetColorBuffer(screen, GX2_RENDER_TARGET_0);
   GX2SetDepthBuffer(vgfx_drc_depth_buffer());
   GX2SetViewport(0.0f, 0.0f, (float)screen->surface.width, (float)screen->surface.height, 0.0f, 1.0f);
   GX2SetScissor(0, 0, screen->surface.width, screen->surface.height);
}

void maptarget_free(MapTarget *m)
{
   if (m->colour.surface.image) MEMFreeToDefaultHeap(m->colour.surface.image);
   if (m->depth.surface.image) MEMFreeToDefaultHeap(m->depth.surface.image);
   memset(m, 0, sizeof(*m));
}
