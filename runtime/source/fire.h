// Fire: Skyrim's campfires, braziers, torches and candles as animated flames (Skyrim animates
// them with particle systems, which the converter does not carry over).
#pragma once
#include "objects.h"

const char *fire_init(void);
// Draws the flames near `cam`, additively, after everything else in the world.
void fire_draw(Objects *o, const void *frame, uint32_t frameSize, Mat4 viewProj, const float cam[3], float time);
uint32_t fire_drawn(void);
void fire_free(void);

// Loose flames (the spells, someone on fire): base point, height, flicker seed, brightness, and
// what burns (FIRE_*: fire, frost, shock, healing light).
enum { FIRE_FLAME, FIRE_FROST, FIRE_SHOCK, FIRE_HEAL };
typedef struct {
   float position[3], height, seed, fade;
   float element;
} FireSprite;
void fire_draw_sprites(Objects *o, const FireSprite *sprites, int count, const void *frame, uint32_t frameSize,
                       float time);
