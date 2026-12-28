// The TV's heads-up display, in Skyrim's style: health, magicka and stamina bars, the compass,
// the crosshair and what it points at, subtitles, the dialogue menu and the damage flash.
#pragma once
#include <stdint.h>

typedef struct {
   float health, magicka, stamina;      // 0..1
   float healthFlash, magickaFlash, staminaFlash; // >0 while a bar flashes (not enough of it)
   float alpha;                          // the HUD as a whole (fades with the setting)
   float healthAlpha, magickaAlpha, staminaAlpha; // each bar shows while it is not full (Skyrim's way)
} HudBars;

typedef struct {
   float bearing;      // radians, clockwise from north
   uint32_t rgba;
   int big;
} HudMarker;

// Call between ui_begin(UI_TV, 1280, 720) and ui_end().
void hud_bars(const HudBars *b);
void hud_compass(float yaw, const HudMarker *markers, int count);
// The health of the one you are fighting (0..1), under the compass, with their name.
void hud_enemy(const char *name, float health, float alpha);
void hud_crosshair(int onTarget);
// "A  Talk  Ysolda" style prompt under the crosshair.
void hud_prompt(const char *button, const char *action, const char *name);
void hud_subtitle(const char *name, const char *text);
// The dialogue menu: `options` lines, `selected` highlighted, with the NPC's name above.
void hud_dialogue(const char *name, const char *const *options, int count, int selected, float y0, float rowHeight);
void hud_damage(float amount);   // red vignette, 0..1
void hud_message(const char *title, const char *line, float alpha);
