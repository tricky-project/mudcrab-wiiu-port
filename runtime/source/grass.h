// Grass: Skyrim's grass models scattered over the land textures that grow them (LTEX -> GRAS),
// built in patches around the player and batched so a patch costs one draw per material.
#pragma once
#include "objects.h"
#include "terrain.h"

void grass_init(void);
// Builds at most one missing patch near `cam` per call, so walking never stalls.
int grass_update(const Terrain *t, Objects *o, const float cam[3]);
// Draws the grass around `cam` with the object shaders (call after objects_draw).
void grass_draw(Objects *o, const void *frame, uint32_t frameSize, Mat4 viewProj, const float cam[3]);
uint32_t grass_drawn(void);  // clumps drawn last frame, for the overlay
void grass_free(void);
// Clump spacing in render units (1.2 is Skyrim-dense; larger is sparser, 0 turns grass off).
// Takes effect for patches built afterwards (grass_init rebuilds them all).
void grass_set_spacing(float spacing);
// How much of the ground at (x, z) is painted with land textures that grow grass (0..1), for
// the player's footsteps.
float grass_cover(const Terrain *t, const Objects *o, float x, float z);
