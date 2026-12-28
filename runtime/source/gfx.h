// Shared GX2 helpers: big-endian reads and block-compressed texture uploads.
#pragma once
#include <coreinit/thread.h>
#include <gx2/mem.h>
#include <gx2/texture.h>
#include <gx2r/buffer.h>
#include <stdint.h>

uint32_t be32(const uint8_t *p);
float bef(const uint8_t *p);

// Bytes of one mip of a BC texture (block bytes: 8 for BC1, 16 for BC3).
uint32_t bc_level_bytes(uint32_t width, uint32_t height, uint32_t level, uint32_t blockBytes);

// Builds a tiled 2D texture (depth 1) or 2D array texture from tightly packed BC blocks laid out
// slice by slice, each slice holding its mips largest first. Returns NULL or an error message.
const char *upload_bc_texture(GX2Texture *tex, GX2SurfaceDim dim, GX2SurfaceFormat format, uint32_t width,
                              uint32_t height, uint32_t depth, uint32_t mips, const uint8_t *data);

void free_texture(GX2Texture *tex);

// Loading progress: `fraction` 0..1 of the whole load, `status` a short line for the screen.
typedef void (*ProgressFn)(float fraction, const char *status);

// Reads a whole file in chunks, reporting progress from `from` to `to`. Returns NULL if the
// file cannot be opened. Free the result with free().
uint8_t *read_file_progress(const char *path, uint32_t *size, ProgressFn progress, float from, float to,
                            const char *status);

// Loading an area on another core while the game runs (see gfx.c). The loader thread's GX2
// work is queued; the graphics core runs it with gfx_pump each frame.
void gfx_set_loader_thread(OSThread *thread);
int gfx_on_loader(void);
// GX2Invalidate, or (on the loader) the CPU half now and the GPU half queued.
void gfx_invalidate(GX2InvalidateMode mode, void *ptr, uint32_t size);
// GX2RUnlockBufferEx, likewise.
void gfx_unlock_buffer(GX2RBuffer *buffer);
// Runs queued GPU work: up to `budget` textures this frame. Returns how many still wait.
uint32_t gfx_pump(uint32_t budget, uint32_t frame);
// Queued GPU work not yet sent to the GPU.
uint32_t gfx_pending(void);

// The shared texture store (texstore.bin, tex<N>.pak): read its index once at start-up.
int texstore_open(const char *sdRoot);
// Uploads texture `id` of the store (its size and mips as the pack's entry gives them).
const char *texstore_upload(GX2Texture *tex, uint32_t id, int alpha, uint32_t width, uint32_t height, uint32_t mips);
