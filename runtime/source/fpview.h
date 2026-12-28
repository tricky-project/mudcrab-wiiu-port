// The player in first person: Skyrim's first-person arms in steel armour with a steel sword in
// the right hand and the Flames spell in the left, animated with Skyrim's first-person
// animations (player.bin).
#pragma once
#include "actors.h"

const char *fpview_load(const char *sdRoot);
int fpview_ready(void);
void fpview_free(void);

// `moving` 0 standing .. 1 walking .. 2 running, `sprint` while sprinting.
void fpview_update(float dt, float moving, int sprint);
// Starts a swing (power: a heavy one) when the sword is free; returns 1 if it started.
int fpview_attack(int power);
// 1 once per swing, at the moment the blade would connect; *power tells which kind.
int fpview_swing_lands(int *power);
int fpview_swinging(void);
// A swing that hit a raised guard bounces off (its follow-through cut short).
void fpview_recoil(void);
void fpview_block(int on);
int fpview_blocking(void);
void fpview_block_hit(void);
// Hold to cast: the hand comes up, then flames stream. Returns 1 while flames are streaming.
int fpview_cast(int on);
void fpview_stagger(void);
// Which weapon is in the hand: its first-person model (0 the steel sword), or -1 for none.
void fpview_set_weapon(int variant);
// Draws the arms (call after the world, with uniforms whose viewProj is `viewProj`).
// `eye`, `yaw`, `pitch`: the camera. Fills `leftHand` with where the flames come from.
void fpview_draw(const void *frame, uint32_t frameSize, const float eye[3], float yaw, float pitch, float leftHand[3]);
