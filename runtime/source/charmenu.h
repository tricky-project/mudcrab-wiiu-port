// Skyrim's Character Menu (B): the four-way compass of Skills (up), Magic (left), Items (right)
// and the Map (down), with the Magic screen for choosing the spell in the left hand and the
// shout on R, and a Skills screen. On the TV, and on the GamePad to tap.
#pragma once
#include <vpad/input.h>

#include "ui.h"

// ---- Spells and shouts ----
enum { SPELL_FLAMES, SPELL_FROSTBITE, SPELL_SPARKS, SPELL_HEALING, SPELL_COUNT };
enum { SHOUT_FORCE, SHOUT_FIRE, SHOUT_FROST, SHOUT_COUNT };

typedef struct {
   const char *name, *school, *desc;
   int element;      // FIRE_* (fire.h): the stream's look
   float range;      // render units (0: the caster)
   float power;      // damage (or healing) per second
   float cost;       // magicka per second
} Spell;

typedef struct {
   const char *name, *words, *desc;
   float cooldown;   // seconds before R works again
} Shout;

extern const Spell kSpells[SPELL_COUNT];
extern const Shout kShouts[SHOUT_COUNT];

// What the player has ready: the left hand's spell (-1: empty, so ZL blocks) and the shout.
typedef struct {
   int leftSpell;
   int shout;
} Loadout;

// ---- The menu ----
typedef enum { CM_CLOSED, CM_TWEEN, CM_MAGIC, CM_SKILLS, CM_MAP } CharMode;
// What the compass picked that main.c opens itself.
enum { CM_PICK_NONE, CM_PICK_ITEMS };

typedef struct {
   CharMode mode;
   int sel;          // tween: 0 skills, 1 magic, 2 items, 3 map; magic: the row
   int tab;          // magic: 0 spells, 1 shouts
   int stickHeld, pressed;
   char note[112];
   float noteTime;
} CharMenu;

void charmenu_open(CharMenu *c);
// Handles input. Returns CM_PICK_ITEMS when Items was chosen (the menu closes; main opens the
// inventory). `level`/`stats` are for the Skills screen.
int charmenu_update(CharMenu *c, const VPADStatus *pad, const VPADTouchData *touch, Loadout *l, float dt);
// The map screen is drawn by main.c (it owns the world map); this draws everything else.
void charmenu_draw(const CharMenu *c, UiTarget target, const Loadout *l, const float stats[3], const char *name);
