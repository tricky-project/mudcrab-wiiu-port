// The rest of the landscape, coarse, out to the horizon (distant.bin from wiiu-pack): drawn
// around the area's own detailed land so the world never ends in sight.
#pragma once
#include "mathutil.h"
#include "terrain.h"

// Reads sd:/wiiu/mudcrab/distant.bin. Returns 0 if there is none (nothing is drawn then).
int distant_load(const char *sdRoot);
int distant_ready(void);
// Draws the chunks within `maxDistance` that the area's own terrain `t` does not fully cover.
void distant_draw(const Terrain *t, const void *frame, uint32_t frameSize, Mat4 viewProj, const float cam[3], float maxDistance);
uint32_t distant_drawn(void);
void distant_free(void);
