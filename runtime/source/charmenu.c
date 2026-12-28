#include "charmenu.h"

#include <math.h>
#include <stdio.h>
#include <string.h>

#include "fire.h"

const Spell kSpells[SPELL_COUNT] = {
   {"Flames", "Destruction", "A gout of fire that does 10 points of damage per second, and sets the target alight.",
    FIRE_FLAME, 5.5f, 10.0f, 13.0f},
   {"Frostbite", "Destruction", "A blast of cold that does 8 points of frost damage per second, and slows the target.",
    FIRE_FROST, 5.5f, 8.0f, 14.0f},
   {"Sparks", "Destruction", "A stream of lightning that does 8 points of shock damage per second, and reaches further.",
    FIRE_SHOCK, 6.5f, 8.0f, 15.0f},
   {"Healing", "Restoration", "Heals the caster 10 points per second.", FIRE_HEAL, 0.0f, 10.0f, 12.0f},
};

const Shout kShouts[SHOUT_COUNT] = {
   {"Unrelenting Force", "Fus Ro Dah", "A blast of force that throws back and staggers everyone in front of you. Dragons stand firm.", 15.0f},
   {"Fire Breath", "Yol Toor Shul", "Breathe a cone of fire that burns everyone in front of you and sets them alight.", 30.0f},
   {"Frost Breath", "Fo Krah Diin", "Breathe a cone of frost that hurts everyone in front of you and slows them down.", 30.0f},
};

static const char *kSkills[18] = {"Illusion", "Conjuration", "Destruction", "Restoration", "Alteration", "Enchanting",
                                  "Smithing", "Heavy Armor", "Block", "Two-Handed", "One-Handed", "Archery",
                                  "Light Armor", "Sneak", "Lockpicking", "Pickpocket", "Speech", "Alchemy"};

// The compass: Skills up, Magic left, Items right, Map down (the order of CharMenu.sel).
static const char *kTween[4] = {"Skills", "Magic", "Items", "Map"};
static const float kTweenDir[4][2] = {{0, -1}, {-1, 0}, {1, 0}, {0, 1}};

void charmenu_open(CharMenu *c)
{
   memset(c, 0, sizeof(*c));
   c->mode = CM_TWEEN;
   c->sel = -1;
   c->pressed = -1;
}

static int rows_in(const CharMenu *c) { return c->tab == 0 ? SPELL_COUNT + 1 : SHOUT_COUNT; }

// GamePad layout (854 x 480).
static void tween_rect(int i, float *x, float *y, float *w, float *h)
{
   *w = 220; *h = 78;
   *x = 427 - *w * 0.5f + kTweenDir[i][0] * 250;
   *y = 220 - *h * 0.5f + kTweenDir[i][1] * 140;
}
static void magic_tab_rect(int t, float *x, float *y, float *w, float *h) { *x = 24 + t * 200; *y = 12; *w = 190; *h = 48; }
static void magic_row_rect(int r, float *x, float *y, float *w, float *h) { *x = 24; *y = 74 + r * 58; *w = 806; *h = 54; }
static void back_rect(float *x, float *y, float *w, float *h) { *x = 664; *y = 412; *w = 170; *h = 56; }
static int hit(float tx, float ty, float x, float y, float w, float h) { return tx >= x && tx < x + w && ty >= y && ty < y + h; }

static void note(CharMenu *c, const char *text)
{
   snprintf(c->note, sizeof(c->note), "%s", text);
   c->noteTime = 2.0f;
}

static void choose(CharMenu *c, Loadout *l, int row)
{
   char line[96];
   if (c->tab == 0) {
      if (row >= SPELL_COUNT) {
         l->leftSpell = -1;
         note(c, "Left hand empty: ZL blocks");
      } else {
         l->leftSpell = row;
         snprintf(line, sizeof(line), "%s equipped (ZL)", kSpells[row].name);
         note(c, line);
      }
   } else {
      l->shout = row;
      snprintf(line, sizeof(line), "%s equipped (R)", kShouts[row].name);
      note(c, line);
   }
}

static int back(CharMenu *c)
{
   if (c->mode == CM_TWEEN) {
      c->mode = CM_CLOSED;
      return 1;
   }
   c->mode = CM_TWEEN;
   c->pressed = -1;
   return 0;
}

static int open_sel(CharMenu *c, int which, const Loadout *l)
{
   c->pressed = -1;
   switch (which) {
   case 0: c->mode = CM_SKILLS; break;
   case 1:
      c->mode = CM_MAGIC;
      c->tab = 0;
      c->sel = l->leftSpell >= 0 ? l->leftSpell : SPELL_COUNT;
      break;
   case 2: c->mode = CM_CLOSED; return CM_PICK_ITEMS;
   case 3: c->mode = CM_MAP; break;
   }
   return CM_PICK_NONE;
}

int charmenu_update(CharMenu *c, const VPADStatus *pad, const VPADTouchData *touch, Loadout *l, float dt)
{
   if (c->mode == CM_CLOSED) return CM_PICK_NONE;
   if (c->noteTime > 0) c->noteTime -= dt;
   uint32_t t = pad->trigger;
   int up = t & (VPAD_BUTTON_UP | VPAD_STICK_L_EMULATION_UP), down = t & (VPAD_BUTTON_DOWN | VPAD_STICK_L_EMULATION_DOWN);
   int left = t & (VPAD_BUTTON_LEFT | VPAD_STICK_L_EMULATION_LEFT), right = t & (VPAD_BUTTON_RIGHT | VPAD_STICK_L_EMULATION_RIGHT);
   if (!(up | down | left | right) && !c->stickHeld) {
      up = pad->leftStick.y > 0.6f;
      down = pad->leftStick.y < -0.6f;
      left = pad->leftStick.x < -0.6f;
      right = pad->leftStick.x > 0.6f;
   }
   c->stickHeld = fabsf(pad->leftStick.y) > 0.4f || fabsf(pad->leftStick.x) > 0.4f;

   if (t & (VPAD_BUTTON_B | VPAD_BUTTON_MINUS)) {
      back(c);
      return CM_PICK_NONE;
   }
   int tapped = -1, tappedTab = -1, tappedBack = 0;
   if (c->mode == CM_MAP) {
      // The GamePad shows the world map itself then (tap a place to travel); B goes back.
   } else if (touch->touched && touch->validity == 0) {
      float x, y, w, h;
      c->pressed = -1;
      if (c->mode == CM_TWEEN) {
         for (int i = 0; i < 4; i++) {
            tween_rect(i, &x, &y, &w, &h);
            if (hit(touch->x, touch->y, x, y, w, h)) c->pressed = i;
         }
      } else {
         back_rect(&x, &y, &w, &h);
         if (hit(touch->x, touch->y, x, y, w, h)) c->pressed = 100;
         if (c->mode == CM_MAGIC) {
            for (int i = 0; i < 2; i++) {
               magic_tab_rect(i, &x, &y, &w, &h);
               if (hit(touch->x, touch->y, x, y, w, h)) c->pressed = 50 + i;
            }
            for (int r = 0; r < rows_in(c); r++) {
               magic_row_rect(r, &x, &y, &w, &h);
               if (hit(touch->x, touch->y, x, y, w, h)) c->pressed = 10 + r;
            }
         }
      }
   } else if (!touch->touched && c->pressed >= 0) {
      if (c->pressed == 100) tappedBack = 1;
      else if (c->pressed >= 50) tappedTab = c->pressed - 50;
      else if (c->pressed >= 10) tapped = c->pressed - 10;
      else tapped = c->pressed;
      c->pressed = -1;
   }
   if (tappedBack) {
      back(c);
      return CM_PICK_NONE;
   }

   switch (c->mode) {
   case CM_TWEEN:
      if (up) c->sel = 0;
      if (left) c->sel = 1;
      if (right) c->sel = 2;
      if (down) c->sel = 3;
      if (tapped >= 0) return open_sel(c, tapped, l);
      if ((t & VPAD_BUTTON_A) && c->sel >= 0) return open_sel(c, c->sel, l);
      break;
   case CM_MAGIC: {
      int n;
      if (tappedTab >= 0 && tappedTab != c->tab) { c->tab = tappedTab; c->sel = 0; }
      if ((t & (VPAD_BUTTON_L | VPAD_BUTTON_R | VPAD_BUTTON_ZL | VPAD_BUTTON_ZR)) || left || right) {
         c->tab ^= 1;
         c->sel = c->tab == 0 ? (l->leftSpell >= 0 ? l->leftSpell : SPELL_COUNT) : l->shout;
      }
      n = rows_in(c);
      if (c->sel < 0 || c->sel >= n) c->sel = 0;
      if (up) c->sel = (c->sel + n - 1) % n;
      if (down) c->sel = (c->sel + 1) % n;
      if (tapped >= 0 && tapped < n) {
         if (tapped == c->sel) choose(c, l, tapped);
         else c->sel = tapped;
      }
      if (t & VPAD_BUTTON_A) choose(c, l, c->sel);
      break;
   }
   default: break;
   }
   return CM_PICK_NONE;
}

// ---- Drawing ----

static void frame(float x, float y, float w, float h, uint32_t c)
{
   ui_rect(x, y, w, 2, c);
   ui_rect(x, y + h - 2, w, 2, c);
   ui_rect(x, y, 2, h, c);
   ui_rect(x + w - 2, y, 2, h, c);
}

static float centred(float cx, float y, float size, uint32_t c, const char *s)
{
   return ui_text(cx - ui_text_width(size, s) * 0.5f, y, size, c, s);
}

// A line of text broken to fit `width`.
static float wrapped(float x, float y, float size, float width, uint32_t c, const char *s)
{
   char line[160];
   while (*s) {
      int n = 0, lastSpace = -1;
      while (s[n] && n < (int)sizeof(line) - 1) {
         line[n] = s[n];
         line[n + 1] = 0;
         if (s[n] == ' ') lastSpace = n;
         if (ui_text_width(size, line) > width && lastSpace > 0) { n = lastSpace; break; }
         n++;
      }
      line[n] = 0;
      ui_text(x, y, size, c, line);
      y += size * 1.6f;
      s += n;
      while (*s == ' ') s++;
   }
   return y;
}

static void bar(float x, float y, float w, float h, float frac, uint32_t c)
{
   ui_rect(x, y, w, h, 0x000000B0);
   ui_rect(x + 2, y + 2, (w - 4) * fmaxf(0.0f, fminf(1.0f, frac)), h - 4, c);
}

static void draw_tv(const CharMenu *c, const Loadout *l, const float stats[3], const char *name)
{
   char line[128];
   ui_begin(UI_TV, 1280.0f, 720.0f);
   if (c->mode == CM_TWEEN) {
      ui_rect(0, 0, 1280, 720, 0x00000088);
      // The compass rose of the Character Menu.
      ui_rect(640 - 1, 200, 2, 320, 0x8A867C90);
      ui_rect(480, 360 - 1, 320, 2, 0x8A867C90);
      ui_rect(640 - 7, 360 - 7, 14, 14, 0xC8BFA4FF);
      for (int i = 0; i < 4; i++) {
         float cx = 640 + kTweenDir[i][0] * 270, cy = 360 + kTweenDir[i][1] * 200;
         int on = i == c->sel;
         float tw = ui_text_width(34, kTween[i]);
         if (on) ui_rect(cx - tw * 0.5f - 22, cy - 26, tw + 44, 56, 0x2E2A22D0);
         centred(cx, cy - 15, 34, on ? 0xFFFFFFFF : 0xC8C2B6FF, kTween[i]);
         if (on) ui_rect(cx - tw * 0.5f, cy + 24, tw, 2, 0xC8BFA4FF);
      }
      centred(640, 660, 16, 0x8A867CFF, "Left Stick: choose    A: open    B: back");
   } else if (c->mode == CM_MAGIC) {
      ui_rect(0, 0, 1280, 720, 0x00000070);
      ui_rect(100, 60, 1080, 600, 0x0A0A0CE8);
      ui_rect(100, 60, 1080, 2, 0x8A867CFF);
      ui_rect(100, 658, 1080, 2, 0x8A867CFF);
      ui_text(130, 80, 30, 0xEDE8DCFF, "Magic");
      const char *tabs[2] = {"Spells", "Shouts"};
      float tx = 130;
      for (int i = 0; i < 2; i++) {
         ui_text(tx, 130, 22, i == c->tab ? 0xF4EFE2FF : 0x8A867CFF, tabs[i]);
         float tw = ui_text_width(22, tabs[i]);
         if (i == c->tab) ui_rect(tx, 158, tw, 2, 0xC8BFA4FF);
         tx += tw + 40;
      }
      ui_rect(600, 120, 2, 500, 0x3A3832FF);
      int n = rows_in(c);
      for (int r = 0; r < n; r++) {
         float y = 186 + r * 44;
         int on = r == c->sel;
         if (on) ui_rect(120, y - 6, 466, 38, 0x2E2A22E0);
         const char *label = c->tab == 0 ? (r < SPELL_COUNT ? kSpells[r].name : "Empty hand (block)") : kShouts[r].name;
         int equipped = c->tab == 0 ? (r < SPELL_COUNT ? l->leftSpell == r : l->leftSpell < 0) : l->shout == r;
         if (equipped) ui_rect(130, y + 8, 9, 9, 0xC8BFA4FF);
         ui_text(152, y, 21, on ? 0xF4EFE2FF : 0xC8C2B6FF, label);
         if (equipped) ui_text(520, y + 3, 16, 0x9A958CFF, c->tab == 0 ? "ZL" : "R");
      }
      // The one picked: what it does.
      int r = c->sel;
      if (c->tab == 0 && r >= 0 && r < SPELL_COUNT) {
         const Spell *s = &kSpells[r];
         ui_text(630, 190, 28, 0xF4EFE2FF, s->name);
         ui_text(630, 232, 17, 0x9A958CFF, s->school);
         snprintf(line, sizeof(line), "Magicka: %.0f per second", s->cost);
         ui_text(630, 262, 17, 0xC8C2B6FF, line);
         wrapped(630, 310, 19, 520, 0xDAD5C9FF, s->desc);
      } else if (c->tab == 0) {
         ui_text(630, 190, 28, 0xF4EFE2FF, "Empty hand");
         wrapped(630, 250, 19, 520, 0xDAD5C9FF, "With nothing in your left hand, ZL raises your weapon to block.");
      } else if (r >= 0 && r < SHOUT_COUNT) {
         const Shout *s = &kShouts[r];
         ui_text(630, 190, 28, 0xF4EFE2FF, s->name);
         ui_text(630, 232, 19, 0xC8BFA4FF, s->words);
         snprintf(line, sizeof(line), "Recharge: %.0f seconds", s->cooldown);
         ui_text(630, 266, 17, 0xC8C2B6FF, line);
         wrapped(630, 310, 19, 520, 0xDAD5C9FF, s->desc);
      }
      ui_text(130, 622, 16, 0x6E6A62FF, "L / R: Spells or Shouts    A: equip    B: back");
   } else if (c->mode == CM_SKILLS) {
      ui_rect(0, 0, 1280, 720, 0x000000A0);
      ui_rect(100, 60, 1080, 600, 0x0A0A0CE8);
      ui_rect(100, 60, 1080, 2, 0x8A867CFF);
      ui_rect(100, 658, 1080, 2, 0x8A867CFF);
      snprintf(line, sizeof(line), "%s", name && name[0] ? name : "Prisoner");
      ui_text(130, 80, 30, 0xEDE8DCFF, line);
      ui_text(1050, 86, 22, 0xC8BFA4FF, "Level 1");
      const char *names[3] = {"Magicka", "Health", "Stamina"};
      const uint32_t cols[3] = {0x3A66C8FF, 0xB8322AFF, 0x3E9A40FF};
      for (int i = 0; i < 3; i++) {
         float x = 140 + i * 340;
         snprintf(line, sizeof(line), "%s  %.0f", names[i], stats ? stats[i] : 100.0f);
         ui_text(x, 140, 19, 0xDAD5C9FF, line);
         bar(x, 168, 300, 14, 1.0f, cols[i]);
      }
      for (int s = 0; s < 18; s++) {
         float x = 140 + (s / 6) * 340, y = 220 + (s % 6) * 56;
         ui_text(x, y, 20, 0xF4EFE2FF, kSkills[s]);
         ui_text(x + 250, y, 20, 0xC8BFA4FF, "15");
         bar(x, y + 28, 290, 8, 0.0f, 0xC8BFA4FF);
      }
      ui_text(140, 588, 16, 0x8A867CFF, "Skills start at their base values; they do not grow with use yet.");
      ui_text(140, 622, 16, 0x6E6A62FF, "B: back");
   }
   if (c->noteTime > 0 && c->note[0]) {
      float nw = ui_text_width(20, c->note);
      ui_rect(640 - nw * 0.5f - 16, 560, nw + 32, 36, 0x000000D0);
      ui_text(640 - nw * 0.5f, 568, 20, 0xF4EFE2FF, c->note);
   }
   ui_end();
}

static void draw_drc(const CharMenu *c, const Loadout *l)
{
   float x, y, w, h;
   ui_begin(UI_DRC, 854.0f, 480.0f);
   ui_rect(0, 0, 854, 480, 0x0C0C10FF);
   if (c->mode == CM_TWEEN) {
      for (int i = 0; i < 4; i++) {
         tween_rect(i, &x, &y, &w, &h);
         int on = i == c->sel || i == c->pressed;
         ui_rect(x, y, w, h, on ? 0x4A4336F0 : 0x2E2A22F0);
         frame(x, y, w, h, on ? 0xC8BFA4FF : 0x5A564EFF);
         centred(x + w * 0.5f, y + h * 0.5f - 12, 25, 0xF4EFE2FF, kTween[i]);
      }
      centred(427, 460, 14, 0x8A867CFF, "Tap one, or use the Left Stick and A. B closes.");
   } else {
      if (c->mode == CM_MAGIC) {
         const char *tabs[2] = {"Spells", "Shouts"};
         for (int i = 0; i < 2; i++) {
            magic_tab_rect(i, &x, &y, &w, &h);
            int on = i == c->tab || c->pressed == 50 + i;
            ui_rect(x, y, w, h, on ? 0x2E2A22F0 : 0x14141ACC);
            if (on) ui_rect(x, y + h - 3, w, 3, 0xC8BFA4FF);
            centred(x + w * 0.5f, y + 14, 19, on ? 0xF4EFE2FF : 0x9A958CFF, tabs[i]);
         }
         for (int r = 0; r < rows_in(c); r++) {
            magic_row_rect(r, &x, &y, &w, &h);
            int on = r == c->sel || c->pressed == 10 + r;
            ui_rect(x, y, w, h - 4, on ? 0x2E2A22F0 : 0x141418C0);
            const char *label = c->tab == 0 ? (r < SPELL_COUNT ? kSpells[r].name : "Empty hand (block)") : kShouts[r].name;
            int equipped = c->tab == 0 ? (r < SPELL_COUNT ? l->leftSpell == r : l->leftSpell < 0) : l->shout == r;
            ui_text(x + 16, y + 15, 20, on ? 0xF4EFE2FF : 0xC8C2B6FF, label);
            if (equipped) ui_text(x + w - 150, y + 17, 16, 0xC8BFA4FF, "Equipped");
         }
         ui_text(24, 430, 14, 0x8A867CFF, "Tap twice to equip.");
      } else {
         centred(427, 200, 22, 0xC8C2B6FF, c->mode == CM_SKILLS ? "Skills are on the TV." : "The map is on the TV.");
      }
      back_rect(&x, &y, &w, &h);
      ui_rect(x, y, w, h, c->pressed == 100 ? 0x4A4336F0 : 0x2E2A22F0);
      centred(x + w * 0.5f, y + 18, 21, 0xF4EFE2FF, "Back");
   }
   if (c->noteTime > 0 && c->note[0]) {
      float nw = ui_text_width(17, c->note);
      ui_rect(427 - nw * 0.5f - 12, 372, nw + 24, 30, 0x000000C0);
      ui_text(427 - nw * 0.5f, 378, 17, 0xF4EFE2FF, c->note);
   }
   ui_end();
}

void charmenu_draw(const CharMenu *c, UiTarget target, const Loadout *l, const float stats[3], const char *name)
{
   if (c->mode == CM_CLOSED) return;
   if (target == UI_DRC) draw_drc(c, l);
   else if (c->mode != CM_MAP) draw_tv(c, l, stats, name);
}
