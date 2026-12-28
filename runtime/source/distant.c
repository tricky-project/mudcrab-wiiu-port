#include "distant.h"

#include "distantshaders_bin.h" // data/distantshaders.bin: shaders/distant.* compiled by glslcompiler
#include "gfx.h"

#include <coreinit/memdefaultheap.h>
#include <gx2/draw.h>
#include <gx2/mem.h>
#include <gx2/registers.h>
#include <gx2/shaders.h>
#include <gx2r/draw.h>
#include <whb/gfx.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define VERTEX_SIZE 20

static struct {
   WHBGfxShaderGroup group;
   uint32_t vsBlock, psBlock;
   uint16_t *indices;
   uint32_t indexCount;
   GX2RBuffer vertices;
   uint32_t chunkCount, side, cells; // vertices per chunk side, cells per chunk side
   int32_t *grids;                   // chunkCount * 2: first cell
   float *bounds;                    // chunkCount * 4: centre, radius
   uint32_t drawn;
   int ready;
} d;

int distant_ready(void) { return d.ready; }
uint32_t distant_drawn(void) { return d.drawn; }

int distant_load(const char *sdRoot)
{
   if (d.ready) return 1;
   char path[256];
   snprintf(path, sizeof(path), "%s/wiiu/mudcrab/distant.bin", sdRoot);
   uint32_t size = 0;
   uint8_t *data = read_file_progress(path, &size, NULL, 0, 0, NULL);
   if (!data) return 0;
   int ok = 0;
   if (size < 20 || memcmp(data, "MCWD", 4) != 0 || be32(data + 4) != 1) goto done;
   d.chunkCount = be32(data + 8);
   d.side = be32(data + 12);
   d.cells = be32(data + 16);
   uint32_t perChunk = d.side * d.side, chunkBytes = 24 + perChunk * VERTEX_SIZE;
   if (!d.chunkCount || d.side < 2 || d.side > 64 || size < 20 + d.chunkCount * chunkBytes) goto done;
   if (!WHBGfxLoadGFDShaderGroup(&d.group, 0, distantshaders_bin) ||
       !WHBGfxInitShaderAttribute(&d.group, "aPosition", 0, 0, GX2_ATTRIB_FORMAT_FLOAT_32_32_32) ||
       !WHBGfxInitShaderAttribute(&d.group, "aNormal", 0, 12, GX2_ATTRIB_FORMAT_SNORM_8_8_8_8) ||
       !WHBGfxInitShaderAttribute(&d.group, "aColour", 0, 16, GX2_ATTRIB_FORMAT_UNORM_8_8_8_8) ||
       !WHBGfxInitFetchShader(&d.group))
      goto done;
   GX2UniformBlock *vs = GX2GetVertexUniformBlock(d.group.vertexShader, "Frame");
   GX2UniformBlock *ps = GX2GetPixelUniformBlock(d.group.pixelShader, "Frame");
   if (!vs) goto done;
   d.vsBlock = vs->offset;
   d.psBlock = ps ? ps->offset : 0;
   // One index list for every chunk: a grid of quads, counter-clockwise from above.
   uint32_t q = d.side - 1;
   d.indexCount = q * q * 6;
   d.indices = MEMAllocFromDefaultHeapEx(d.indexCount * sizeof(uint16_t), GX2_INDEX_BUFFER_ALIGNMENT);
   d.grids = malloc(d.chunkCount * 2 * sizeof(int32_t));
   d.bounds = malloc(d.chunkCount * 4 * sizeof(float));
   d.vertices.flags = GX2R_RESOURCE_BIND_VERTEX_BUFFER | GX2R_RESOURCE_USAGE_CPU_WRITE | GX2R_RESOURCE_USAGE_GPU_READ;
   d.vertices.elemSize = VERTEX_SIZE;
   d.vertices.elemCount = d.chunkCount * perChunk;
   if (!d.indices || !d.grids || !d.bounds || !GX2RCreateBuffer(&d.vertices)) goto done;
   uint32_t k = 0;
   for (uint32_t row = 0; row < q; row++)
      for (uint32_t col = 0; col < q; col++) {
         uint16_t sw = (uint16_t)(row * d.side + col), se = sw + 1, nw = (uint16_t)(sw + d.side), ne = nw + 1;
         d.indices[k++] = sw; d.indices[k++] = se; d.indices[k++] = ne;
         d.indices[k++] = sw; d.indices[k++] = ne; d.indices[k++] = nw;
      }
   GX2Invalidate(GX2_INVALIDATE_MODE_CPU_ATTRIBUTE_BUFFER, d.indices, d.indexCount * sizeof(uint16_t));
   uint8_t *dst = GX2RLockBufferEx(&d.vertices, 0);
   const uint8_t *src = data + 20;
   for (uint32_t c = 0; c < d.chunkCount; c++, src += chunkBytes) {
      d.grids[c * 2] = (int32_t)be32(src);
      d.grids[c * 2 + 1] = (int32_t)be32(src + 4);
      for (int i = 0; i < 4; i++) d.bounds[c * 4 + i] = bef(src + 8 + i * 4);
      memcpy(dst + c * perChunk * VERTEX_SIZE, src + 24, perChunk * VERTEX_SIZE);
   }
   GX2RUnlockBufferEx(&d.vertices, 0);
   ok = d.ready = 1;
done:
   free(data);
   if (!ok) distant_free();
   return ok;
}

// Whether the area's own land covers every cell of chunk `c` (then it is not drawn at all).
static int covered(const Terrain *t, uint32_t c)
{
   if (!t || !t->cellAt) return 0;
   for (uint32_t y = 0; y < d.cells; y++)
      for (uint32_t x = 0; x < d.cells; x++) {
         int gx = d.grids[c * 2] + (int)x - t->gridMinX, gy = d.grids[c * 2 + 1] + (int)y - t->gridMinY;
         if (gx < 0 || gy < 0 || gx >= t->gridW || gy >= t->gridH || t->cellAt[gy * t->gridW + gx] < 0) return 0;
      }
   return 1;
}

void distant_draw(const Terrain *t, const void *frame, uint32_t frameSize, Mat4 viewProj, const float cam[3], float maxDistance)
{
   d.drawn = 0;
   if (!d.ready) return;
   float planes[6][4];
   frustum_planes(&viewProj, planes);
   GX2SetShaderMode(GX2_SHADER_MODE_UNIFORM_BLOCK);
   GX2SetFetchShader(&d.group.fetchShader);
   GX2SetVertexShader(d.group.vertexShader);
   GX2SetPixelShader(d.group.pixelShader);
   GX2SetVertexUniformBlock(d.vsBlock, frameSize, frame);
   GX2SetPixelUniformBlock(d.psBlock, frameSize, frame);
   GX2SetDepthOnlyControl(TRUE, TRUE, GX2_COMPARE_FUNC_LEQUAL);
   GX2SetCullOnlyControl(GX2_FRONT_FACE_CCW, FALSE, FALSE);
   uint32_t perChunk = d.side * d.side;
   for (uint32_t c = 0; c < d.chunkCount; c++) {
      const float *b = d.bounds + c * 4;
      float dx = b[0] - cam[0], dz = b[2] - cam[2];
      float reach = maxDistance + b[3];
      if (dx * dx + dz * dz > reach * reach) continue;
      if (!sphere_in_frustum(planes, b, b[3])) continue;
      if (covered(t, c)) continue;
      GX2RSetAttributeBuffer(&d.vertices, 0, VERTEX_SIZE, c * perChunk * VERTEX_SIZE);
      GX2DrawIndexedEx(GX2_PRIMITIVE_MODE_TRIANGLES, d.indexCount, GX2_INDEX_TYPE_U16, d.indices, 0, 1);
      d.drawn++;
   }
}

void distant_free(void)
{
   if (d.vertices.buffer) GX2RDestroyBufferEx(&d.vertices, 0);
   if (d.indices) MEMFreeToDefaultHeap(d.indices);
   free(d.grids);
   free(d.bounds);
   if (d.group.vertexShader) WHBGfxFreeShaderGroup(&d.group);
   memset(&d, 0, sizeof(d));
}
