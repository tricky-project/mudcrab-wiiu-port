#include "fire.h"

#include "fireshaders_bin.h" // data/fireshaders.bin: shaders/fire.* compiled by glslcompiler

#include <gx2/draw.h>
#include <gx2/mem.h>
#include <gx2/registers.h>
#include <gx2/shaders.h>
#include <gx2r/buffer.h>
#include <gx2r/draw.h>
#include <whb/gfx.h>
#include <math.h>
#include <string.h>

#define FIRE_DISTANCE 140.0f // render units: further flames are lost in the fog anyway

static struct {
   int ready;
   WHBGfxShaderGroup group;
   uint32_t vsFrame, vsFire, psFire;
   GX2RBuffer corners;
   uint32_t drawn;
} f;

const char *fire_init(void)
{
   memset(&f, 0, sizeof(f));
   if (!WHBGfxLoadGFDShaderGroup(&f.group, 0, fireshaders_bin) ||
       !WHBGfxInitShaderAttribute(&f.group, "aCorner", 0, 0, GX2_ATTRIB_FORMAT_FLOAT_32_32) ||
       !WHBGfxInitFetchShader(&f.group))
      return "The built-in fire shaders failed to load.";
   GX2UniformBlock *vf = GX2GetVertexUniformBlock(f.group.vertexShader, "Frame");
   GX2UniformBlock *vb = GX2GetVertexUniformBlock(f.group.vertexShader, "Fire");
   GX2UniformBlock *pb = GX2GetPixelUniformBlock(f.group.pixelShader, "Fire");
   if (!vf || !vb || !pb) return "The fire shaders are missing their uniform blocks.";
   f.vsFrame = vf->offset;
   f.vsFire = vb->offset;
   f.psFire = pb->offset;
   f.corners.flags = GX2R_RESOURCE_BIND_VERTEX_BUFFER | GX2R_RESOURCE_USAGE_CPU_WRITE | GX2R_RESOURCE_USAGE_GPU_READ;
   f.corners.elemSize = 8;
   f.corners.elemCount = 6;
   if (!GX2RCreateBuffer(&f.corners)) return "Out of memory for fire";
   static const float quad[12] = {-1, 0, 1, 0, 1, 1, -1, 0, 1, 1, -1, 1};
   memcpy(GX2RLockBufferEx(&f.corners, 0), quad, sizeof(quad));
   GX2RUnlockBufferEx(&f.corners, 0);
   f.ready = 1;
   return NULL;
}

void fire_draw(Objects *o, const void *frame, uint32_t frameSize, Mat4 viewProj, const float cam[3], float time)
{
   f.drawn = 0;
   if (!f.ready || !o->loaded || !o->fireCount) return;
   float planes[6][4];
   frustum_planes(&viewProj, planes);
   int bound = 0;
   for (uint32_t i = 0; i < o->fireCount; i++) {
      const ObjFire *fire = &o->fires[i];
      if (o->fireOff && o->fireOff[i]) continue; // a quest has it out (or not yet burning)
      float dx = fire->position[0] - cam[0], dy = fire->position[1] - cam[1], dz = fire->position[2] - cam[2];
      float dist = sqrtf(dx * dx + dy * dy + dz * dz);
      if (dist > FIRE_DISTANCE) continue;
      float centre[3] = {fire->position[0], fire->position[1] + fire->height * 0.5f, fire->position[2]};
      if (!sphere_in_frustum(planes, centre, fire->height)) continue;
      float *u = objects_uniform_slot(o);
      if (!u) break;
      if (!bound) {
         GX2SetShaderMode(GX2_SHADER_MODE_UNIFORM_BLOCK);
         GX2SetFetchShader(&f.group.fetchShader);
         GX2SetVertexShader(f.group.vertexShader);
         GX2SetPixelShader(f.group.pixelShader);
         GX2SetVertexUniformBlock(f.vsFrame, frameSize, frame);
         GX2SetDepthOnlyControl(TRUE, FALSE, GX2_COMPARE_FUNC_LEQUAL);
         GX2SetCullOnlyControl(GX2_FRONT_FACE_CCW, FALSE, FALSE);
         GX2SetColorControl(GX2_LOGIC_OP_COPY, 0x01, FALSE, TRUE);
         GX2SetBlendControl(GX2_RENDER_TARGET_0, GX2_BLEND_MODE_ONE, GX2_BLEND_MODE_ONE, GX2_BLEND_COMBINE_MODE_ADD, TRUE,
                            GX2_BLEND_MODE_ZERO, GX2_BLEND_MODE_ONE, GX2_BLEND_COMBINE_MODE_ADD);
         GX2RSetAttributeBuffer(&f.corners, 0, 8, 0);
         bound = 1;
      }
      u[0] = fire->position[0];
      u[1] = fire->position[1];
      u[2] = fire->position[2];
      u[3] = fire->height;
      u[4] = time;
      u[5] = (float)(i % 97) * 0.173f; // each fire flickers differently
      u[6] = 1.0f - fminf(1.0f, fmaxf(0.0f, (dist - FIRE_DISTANCE * 0.75f) / (FIRE_DISTANCE * 0.25f)));
      u[7] = 0.0f;
      uint32_t *words = (uint32_t *)u; // uniform blocks are read little-endian by the GPU
      for (int w = 0; w < 8; w++) words[w] = __builtin_bswap32(words[w]);
      GX2Invalidate(GX2_INVALIDATE_MODE_CPU | GX2_INVALIDATE_MODE_UNIFORM_BLOCK, u, 32);
      GX2SetVertexUniformBlock(f.vsFire, 32, u);
      GX2SetPixelUniformBlock(f.psFire, 32, u);
      GX2DrawEx(GX2_PRIMITIVE_MODE_TRIANGLES, 6, 0, 1);
      f.drawn++;
   }
   if (bound) {
      GX2SetColorControl(GX2_LOGIC_OP_COPY, 0x00, FALSE, TRUE);
      GX2SetDepthOnlyControl(TRUE, TRUE, GX2_COMPARE_FUNC_LEQUAL);
   }
}

void fire_draw_sprites(Objects *o, const FireSprite *sprites, int count, const void *frame, uint32_t frameSize,
                       float time)
{
   if (!f.ready || count <= 0) return;
   GX2SetShaderMode(GX2_SHADER_MODE_UNIFORM_BLOCK);
   GX2SetFetchShader(&f.group.fetchShader);
   GX2SetVertexShader(f.group.vertexShader);
   GX2SetPixelShader(f.group.pixelShader);
   GX2SetVertexUniformBlock(f.vsFrame, frameSize, frame);
   GX2SetDepthOnlyControl(TRUE, FALSE, GX2_COMPARE_FUNC_LEQUAL);
   GX2SetCullOnlyControl(GX2_FRONT_FACE_CCW, FALSE, FALSE);
   GX2SetColorControl(GX2_LOGIC_OP_COPY, 0x01, FALSE, TRUE);
   GX2SetBlendControl(GX2_RENDER_TARGET_0, GX2_BLEND_MODE_ONE, GX2_BLEND_MODE_ONE, GX2_BLEND_COMBINE_MODE_ADD, TRUE,
                      GX2_BLEND_MODE_ZERO, GX2_BLEND_MODE_ONE, GX2_BLEND_COMBINE_MODE_ADD);
   GX2RSetAttributeBuffer(&f.corners, 0, 8, 0);
   for (int i = 0; i < count; i++) {
      float *u = objects_uniform_slot(o);
      if (!u) break;
      u[0] = sprites[i].position[0];
      u[1] = sprites[i].position[1];
      u[2] = sprites[i].position[2];
      u[3] = sprites[i].height;
      u[4] = time;
      u[5] = sprites[i].seed;
      u[6] = sprites[i].fade;
      u[7] = sprites[i].element;
      uint32_t *words = (uint32_t *)u;
      for (int w = 0; w < 8; w++) words[w] = __builtin_bswap32(words[w]);
      GX2Invalidate(GX2_INVALIDATE_MODE_CPU | GX2_INVALIDATE_MODE_UNIFORM_BLOCK, u, 32);
      GX2SetVertexUniformBlock(f.vsFire, 32, u);
      GX2SetPixelUniformBlock(f.psFire, 32, u);
      GX2DrawEx(GX2_PRIMITIVE_MODE_TRIANGLES, 6, 0, 1);
   }
   GX2SetColorControl(GX2_LOGIC_OP_COPY, 0x00, FALSE, TRUE);
   GX2SetDepthOnlyControl(TRUE, TRUE, GX2_COMPARE_FUNC_LEQUAL);
}

uint32_t fire_drawn(void) { return f.drawn; }

void fire_free(void)
{
   if (f.corners.buffer) GX2RDestroyBufferEx(&f.corners, 0);
   if (f.group.vertexShader) WHBGfxFreeShaderGroup(&f.group);
   memset(&f, 0, sizeof(f));
}
