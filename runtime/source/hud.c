#include "hud.h"

#include "ui.h"

#include <math.h>
#include <stdio.h>
#include <string.h>

static uint32_t with_alpha(uint32_t rgba, float a)
{
   uint32_t al = (uint32_t)((rgba & 0xFF) * (a < 0 ? 0 : a > 1 ? 1 : a));
   return (rgba & 0xFFFFFF00u) | al;
}

// Skyrim's meters: a long thin bar in a dark sleeve with a fine pale rim, each end drawn out
// into a pointed cap with a small diamond beyond it. Health (the middle) empties from both
// ends towards its centre; magicka (left) and stamina (right) empty towards the middle of the
// screen, so what is left always sits by the health bar.
enum { ANCHOR_CENTRE, ANCHOR_RIGHT, ANCHOR_LEFT };

static uint32_t shade(uint32_t rgba, float k)
{
   float r = (float)(rgba >> 24) * k, g = (float)((rgba >> 16) & 0xFF) * k, b = (float)((rgba >> 8) & 0xFF) * k;
   uint32_t R = r > 255 ? 255 : (uint32_t)r, G = g > 255 ? 255 : (uint32_t)g, B = b > 255 ? 255 : (uint32_t)b;
   return (R << 24) | (G << 16) | (B << 8) | (rgba & 0xFF);
}

// A pointed cap: columns shrinking to a point over `len` pixels, `dir` -1 to the left, 1 right.
static void cap(float x, float cy, float halfH, float len, int dir, uint32_t rgba)
{
   for (int i = 0; i < (int)len; i++) {
      float hh = halfH * (1.0f - (float)i / len);
      if (hh < 0.5f) hh = 0.5f;
      ui_rect(x + dir * i - (dir < 0 ? 1 : 0), cy - hh, 1, hh * 2.0f, rgba);
   }
}

static void bar(float cx, float y, float w, float fill, uint32_t colour, float flash, float alpha, int anchor)
{
   if (alpha <= 0.01f) return;
   const float h = 9.0f, cy = y + h * 0.5f, capLen = 14.0f;
   fill = fill < 0 ? 0 : fill > 1 ? 1 : fill;
   float left = cx - w * 0.5f, right = cx + w * 0.5f;
   uint32_t rim = with_alpha(0xB8B09CFF, alpha * 0.85f), sleeve = with_alpha(0x050505FF, alpha * 0.62f);
   // The sleeve and its pointed ends (rim first, a pixel larger, then the dark inside).
   ui_rect(left, y - 3, w, h + 6, rim);
   cap(left, cy, h * 0.5f + 3.0f, capLen + 3.0f, -1, rim);
   cap(right, cy, h * 0.5f + 3.0f, capLen + 3.0f, 1, rim);
   ui_rect(left, y - 2, w, h + 4, sleeve);
   cap(left, cy, h * 0.5f + 2.0f, capLen + 1.0f, -1, sleeve);
   cap(right, cy, h * 0.5f + 2.0f, capLen + 1.0f, 1, sleeve);
   // A small diamond and a hair of rule beyond each point.
   for (int side = -1; side <= 1; side += 2) {
      float tip = side < 0 ? left - capLen - 4.0f : right + capLen + 4.0f;
      float dx = tip + side * 6.0f;
      ui_rect(dx - 1, cy - 3, 2, 6, rim);
      ui_rect(dx - 3, cy - 1, 6, 2, rim);
      ui_rect(dx - 2, cy - 2, 4, 4, rim);
      ui_rect(side < 0 ? dx - 12 : dx + 4, cy - 0.5f, 8, 1, with_alpha(0xB8B09CFF, alpha * 0.5f));
   }
   // The meter itself.
   float fw = (w - 4.0f) * fill, x0;
   if (anchor == ANCHOR_CENTRE) x0 = cx - fw * 0.5f;
   else if (anchor == ANCHOR_RIGHT) x0 = right - 2.0f - fw;
   else x0 = left + 2.0f;
   uint32_t c = colour;
   if (flash > 0.0f && fmodf(flash, 0.3f) > 0.15f) c = shade(colour, 1.9f);
   if (fw > 0.5f) {
      ui_rect(x0, y, fw, h, with_alpha(c, alpha));
      ui_rect(x0, y, fw, 2, with_alpha(shade(c, 1.45f), alpha));         // the lit top edge
      ui_rect(x0, y + h * 0.5f - 0.5f, fw, 1, with_alpha(shade(c, 1.2f), alpha * 0.8f));
      ui_rect(x0, y + h - 2, fw, 2, with_alpha(shade(c, 0.55f), alpha)); // the shadowed underside
      // The ends of the fill taper like the sleeve, a few pixels each.
      if (anchor != ANCHOR_LEFT) cap(x0, cy, h * 0.5f, 3.0f, -1, with_alpha(c, alpha));
      if (anchor != ANCHOR_RIGHT) cap(x0 + fw, cy, h * 0.5f, 3.0f, 1, with_alpha(c, alpha));
   }
}

void hud_bars(const HudBars *b)
{
   if (b->alpha <= 0.01f) return;
   const float y = 668.0f;
   bar(212.0f, y, 236.0f, b->magicka, 0x2D5BC2FF, b->magickaFlash, b->alpha * b->magickaAlpha, ANCHOR_RIGHT);
   bar(640.0f, y, 300.0f, b->health, 0xA21E18FF, b->healthFlash, b->alpha * b->healthAlpha, ANCHOR_CENTRE);
   bar(1068.0f, y, 236.0f, b->stamina, 0x3B8F34FF, b->staminaFlash, b->alpha * b->staminaAlpha, ANCHOR_LEFT);
}

void hud_enemy(const char *name, float health, float alpha)
{
   // Skyrim's: the foe's name over a red bar, under the compass, while you fight them.
   if (alpha <= 0.01f) return;
   const float y = 78.0f;
   if (name && name[0]) {
      float w = ui_text_width(17.0f, name);
      ui_text(640.0f - w * 0.5f, y - 2.0f, 17.0f, with_alpha(0xEDE8DCFF, alpha), name);
   }
   bar(640.0f, y + 26.0f, 230.0f, health, 0xA21E18FF, 0.0f, alpha, ANCHOR_CENTRE);
}

void hud_compass(float yaw, const HudMarker *markers, int count)
{
   const float cx = 640.0f, y = 26.0f, half = 300.0f, fov = 3.14159265f * 0.62f; // the strip spans ~110 degrees
   ui_rect(cx - half - 10, y - 4, half * 2 + 20, 30, 0x0A0A0AA8);
   ui_rect(cx - half - 10, y + 26, half * 2 + 20, 2, 0x8A867CB0);
   ui_rect(cx - half - 10, y - 4, half * 2 + 20, 1, 0x8A867C70);
   static const char *names[8] = {"N", "NE", "E", "SE", "S", "SW", "W", "NW"};
   for (int i = 0; i < 32; i++) {
      float bearing = i * (6.2831853f / 32.0f);
      float d = remainderf(bearing - yaw, 6.2831853f);
      if (fabsf(d) > fov) continue;
      float x = cx + d / fov * half;
      if (i % 4 == 0) {
         const char *n = names[i / 4];
         float size = (i % 8 == 0) ? 20.0f : 15.0f;
         ui_text(x - ui_text_width(size, n) * 0.5f, y + (i % 8 == 0 ? 1 : 4), size, i == 0 ? 0xF4E8C0FF : 0xD8D2C4FF, n);
      } else {
         ui_rect(x - 1, y + 16, 2, 7, 0xB8B2A6C0);
      }
   }
   for (int k = 0; k < count; k++) {
      float d = remainderf(markers[k].bearing - yaw, 6.2831853f);
      if (fabsf(d) > fov) continue;
      float x = cx + d / fov * half;
      float s = markers[k].big ? 10.0f : 6.0f;
      ui_rect(x - s * 0.5f - 1, y + 10 - s * 0.5f - 1, s + 2, s + 2, 0x000000C0);
      ui_rect(x - s * 0.5f, y + 10 - s * 0.5f, s, s, markers[k].rgba);
   }
}

void hud_crosshair(int onTarget)
{
   uint32_t c = onTarget ? 0xF4EFE2F0 : 0xD8D2C4A0;
   ui_rect(639, 352, 2, 16, c);
   ui_rect(632, 359, 16, 2, c);
}

void hud_prompt(const char *button, const char *action, const char *name)
{
   float size = 22.0f;
   float tw = ui_text_width(size, action) + (name && name[0] ? ui_text_width(size, name) + 14 : 0);
   float x = 640.0f - (tw + 40) * 0.5f, y = 392.0f;
   ui_rect(x - 10, y - 6, tw + 60, 36, 0x000000A0);
   ui_rect(x, y, 26, 26, 0x2E9A3AFF); // the GamePad's A
   ui_text(x + 7, y + 3, 20, 0xFFFFFFFF, button);
   ui_text(x + 38, y + 2, size, 0xF4EFE2FF, action);
   if (name && name[0]) ui_text(x + 38 + ui_text_width(size, action) + 14, y + 2, size, 0xC8BFA4FF, name);
}

// Breaks `text` into lines of at most `width` pixels; returns the count (max 3 lines).
static int wrap(const char *text, float size, float width, char lines[3][160])
{
   int n = 0;
   const char *p = text;
   while (*p && n < 3) {
      while (*p == ' ') p++;
      int len = 0, lastSpace = -1;
      char buf[160];
      while (p[len] && len < 159) {
         buf[len] = p[len];
         buf[len + 1] = 0;
         if (p[len] == ' ') lastSpace = len;
         if (ui_text_width(size, buf) > width) break;
         len++;
      }
      int take = len;
      if (p[len] && lastSpace > 0) take = lastSpace;
      memcpy(lines[n], p, (size_t)take);
      lines[n][take] = 0;
      if (n == 2 && p[take]) { // too long for three lines: end with an ellipsis
         int l = take > 3 ? take - 3 : 0;
         strcpy(lines[n] + l, "...");
      }
      n++;
      p += take;
   }
   return n;
}

void hud_subtitle(const char *name, const char *text)
{
   if (!text || !text[0]) return;
   char lines[3][160];
   char full[400];
   if (name && name[0]) snprintf(full, sizeof(full), "%s: %s", name, text);
   else snprintf(full, sizeof(full), "%s", text);
   float size = 22.0f;
   int n = wrap(full, size, 980.0f, lines);
   float y = 590.0f - (n - 1) * 30.0f;
   for (int i = 0; i < n; i++) {
      float w = ui_text_width(size, lines[i]);
      ui_rect(640 - w * 0.5f - 10, y + i * 30 - 4, w + 20, 30, 0x00000090);
      ui_text(640 - w * 0.5f, y + i * 30, size, 0xF4EFE2FF, lines[i]);
   }
}

void hud_dialogue(const char *name, const char *const *options, int count, int selected, float y0, float rowHeight)
{
   float size = 22.0f;
   float top = y0 - 50.0f;
   ui_rect(700, top - 10, 560, count * rowHeight + 70, 0x000000A8);
   ui_text(720, top, 26, 0xEDE8DCFF, name && name[0] ? name : "");
   ui_rect(720, top + 34, 520, 2, 0x5A564EFF);
   for (int i = 0; i < count; i++) {
      float y = y0 + i * rowHeight;
      int on = i == selected;
      if (on) ui_rect(712, y - 5, 536, rowHeight - 2, 0x2E2A22E0);
      char lines[3][160];
      wrap(options[i], size, 500.0f, lines);
      ui_text(724, y, size, on ? 0xF4EFE2FF : 0xA8A397FF, lines[0]);
   }
}

void hud_damage(float amount)
{
   if (amount <= 0.01f) return;
   float a = amount > 1 ? 1 : amount;
   uint32_t c = with_alpha(0x8A0A06FF, a * 0.55f);
   for (int i = 0; i < 6; i++) { // a soft-ish red border
      float t = 10.0f + i * 12.0f;
      uint32_t ci = with_alpha(c, a * 0.55f * (1.0f - i / 6.0f));
      ui_rect(0, 0, 1280, t, ci);
      ui_rect(0, 720 - t, 1280, t, ci);
      ui_rect(0, 0, t, 720, ci);
      ui_rect(1280 - t, 0, t, 720, ci);
   }
}

void hud_message(const char *title, const char *line, float alpha)
{
   if (alpha <= 0.01f) return;
   ui_rect(0, 0, 1280, 720, with_alpha(0x000000FF, alpha * 0.7f));
   float w = ui_text_width(44, title);
   ui_text(640 - w * 0.5f, 300, 44, with_alpha(0xEDE8DCFF, alpha), title);
   if (line && line[0]) {
      float lw = ui_text_width(20, line);
      ui_text(640 - lw * 0.5f, 372, 20, with_alpha(0x9A958CFF, alpha), line);
   }
}
