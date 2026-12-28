// An offscreen picture for the GamePad map: drawn now and then, shown every frame.
#pragma once
#include <gx2/surface.h>
#include <gx2/texture.h>

typedef struct {
   GX2ColorBuffer colour;
   GX2DepthBuffer depth;
   GX2Texture texture; // the colour buffer, read as a texture
   uint32_t width, height;
} MapTarget;

const char *maptarget_init(MapTarget *m, uint32_t width, uint32_t height);
// During the GamePad pass: clear the map picture and draw into it until maptarget_end.
void maptarget_begin(MapTarget *m, float r, float g, float b);
// Back to the GamePad screen; the picture can then be drawn with ui_image.
void maptarget_end(MapTarget *m);
void maptarget_free(MapTarget *m);
