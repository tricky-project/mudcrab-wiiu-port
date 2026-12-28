// Mudcrab Wii U runtime: Skyrim around Whiterun - a title menu with graphics options, then
// textured terrain, water, grass, buildings and trees with collision, the walled city of Whiterun
// through its gate, Dragonsreach at the top of the city, Skyrim's people going about their day,
// a sky that turns from day to night, torch and fire light, and Skyrim's music.
//
// Loads from sd:/wiiu/mudcrab/ (built on the PC by wiiu-pack): terrain.bin, objects.bin and
// actors.bin (the hold around the city), the same with whiterun_ (inside the walls) and
// dragonsreach_ (the Jarl's hall), sky.bin and music/*.ogg. Options are kept in settings.txt.
// Renders first person on the TV; the GamePad shows a map, the controls and a way back to the
// main menu.
//
// Controls (GamePad):
//   Menu: up/down or the stick to choose, A to confirm, or tap an option on the GamePad
//   Left stick   move            Right stick  look
//   A            jump; near a door, go through it
//   B (hold)     sprint
//   X            toggle flying (no collision); ZR / ZL fly up / down
//   L / R        zoom the GamePad map out / in
//   +            pause: return to the main menu      -  show the controls on the GamePad
//   HOME         quit

#include <coreinit/event.h>
#include <coreinit/memdefaultheap.h>
#include <coreinit/mutex.h>
#include <coreinit/thread.h>
#include <coreinit/time.h>
#include <gx2/mem.h>
#include <gx2/registers.h>
#include <vpad/input.h>
#include <whb/gfx.h>
#include <whb/log.h>
#include <whb/log_console.h>
#include <whb/proc.h>
#include <whb/sdcard.h>

#include <dirent.h>
#include <malloc.h>
#include <ctype.h>
#include <math.h>
#include <sys/stat.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "actors.h"
#include "dialogue.h"
#include "fire.h"
#include "fpview.h"
#include "gfx.h"
#include "grass.h"
#include "hud.h"
#include "items.h"
#include "jobs.h"
#include "mathutil.h"
#include "music.h"
#include "objects.h"
#include "player.h"
#include "quest.h"
#include "navmesh.h"
#include "settings.h"
#include "sfx.h"
#include "sky.h"
#include "terrain.h"
#include "timeofday.h"
#include "distant.h"
#include "maptarget.h"
#include "menus.h"
#include "charmenu.h"
#include "ui.h"
#include "vgfx.h"
#include "water.h"

#define REPEATS_PER_CELL 24.0f // Skyrim tiles land textures 24 times across a cell
#define DOOR_REACH 5.0f        // how close (render units) a door must be to use it (Skyrim puts
                               // you a few metres from the door you came through)
#define MAX_LIGHTS 8           // point lights per frame (the shaders' lightPos[8])
#define LIGHT_REACH 60.0f      // lights further than this (beyond their radius) are not shaded
#define NPC_DISTANCE 75.0f     // people are drawn this far out
#define UNIFORM_SLOT 512       // bytes per frame-uniform block: [parity][TV, GamePad]

// The uniform block shared by the terrain, object, water, sky and character shaders (std140,
// see shaders/terrain.vert).
typedef struct {
   float viewProj[16];
   float cameraPos[4];
   float sunDir[4];
   float fogColour[4];
   float fogRange[4];
   float sunColour[4];
   float ambientColour[4];
   float lightPos[MAX_LIGHTS][4];
   float lightColour[MAX_LIGHTS][4];
} FrameUniforms;
_Static_assert(sizeof(FrameUniforms) <= UNIFORM_SLOT, "frame uniforms fit their slot");

// The light of one frame: sun (or moons), sky, fog and the nearest torches and fires.
typedef struct {
   float sunDir[3], sun[3], ambient[3], fog[3];
   float fogStart, fogEnd, exposure;
   int lightCount;
   float lightPos[MAX_LIGHTS][4], lightColour[MAX_LIGHTS][4];
} Lighting;

static SkyColours gTimes[4];   // sunrise, day, sunset, night (sky.bin)

static void upload_uniforms(FrameUniforms *u, Mat4 viewProj, const float cam[3], int fog, float repeatsPerUnit,
                            const Lighting *l)
{
   memset(u, 0, sizeof(*u));
   memcpy(u->viewProj, viewProj.m, sizeof(u->viewProj));
   u->cameraPos[0] = cam[0]; u->cameraPos[1] = cam[1]; u->cameraPos[2] = cam[2]; u->cameraPos[3] = 1.0f;
   for (int i = 0; i < 3; i++) {
      u->sunDir[i] = l->sunDir[i];
      u->fogColour[i] = l->fog[i]; // fog fades into the horizon, so distant land melts into the sky
      u->sunColour[i] = l->sun[i];
      u->ambientColour[i] = l->ambient[i];
   }
   u->fogColour[3] = 1.0f;
   u->fogRange[0] = l->fogStart; u->fogRange[1] = l->fogEnd; u->fogRange[2] = fog ? 0.0f : 1.0f;
   u->fogRange[3] = repeatsPerUnit;
   u->sunColour[3] = l->exposure;
   u->ambientColour[3] = (float)l->lightCount;
   memcpy(u->lightPos, l->lightPos, sizeof(u->lightPos));
   memcpy(u->lightColour, l->lightColour, sizeof(u->lightColour));
   uint32_t *words = (uint32_t *)u; // the GPU reads uniform blocks as little-endian
   for (uint32_t i = 0; i < sizeof(*u) / 4; i++) words[i] = __builtin_bswap32(words[i]);
   GX2Invalidate(GX2_INVALIDATE_MODE_CPU | GX2_INVALIDATE_MODE_UNIFORM_BLOCK, u, sizeof(*u));
}

static void lift(float c[3], const float floor[3])
{
   for (int i = 0; i < 3; i++)
      if (c[i] < floor[i]) c[i] = floor[i];
}

// Outdoors: the sky and light for the hour. Indoors: no sun, warm firelit air.
static void outdoor_light(float hours, SkyState *sky, Lighting *l)
{
   timeofday(gTimes, hours, sky, l->sunDir);
   memcpy(l->sun, sky->colours.sunlight, 12);
   memcpy(l->ambient, sky->colours.ambient, 12);
   memcpy(l->fog, sky->colours.horizon, 12);
   // Never pitch black: Skyrim's nights are dark blue, not black.
   static const float nightAmbient[3] = {0.13f, 0.15f, 0.22f}, nightSun[3] = {0.10f, 0.12f, 0.18f};
   lift(l->ambient, nightAmbient);
   lift(l->sun, nightSun);
   // The moon gives a little cool light; the sun's light fades as it sets.
   float sunUp = sky->sunPos[1] < 0.0f ? 0.0f : sky->sunPos[1] > 0.2f ? 1.0f : sky->sunPos[1] / 0.2f;
   for (int i = 0; i < 3; i++) l->sun[i] *= 0.35f + 0.65f * (sky->night > 0.5f ? 1.0f : sunUp);
}

// Indoors: the cell's own ambient and directional light (areas.txt), lifted so halls lit by
// braziers are not lost in the dark on a TV, with warm fire-lit air.
static float gIndoorAmbient[3] = {0.34f, 0.29f, 0.24f}, gIndoorDirect[3] = {0.20f, 0.18f, 0.15f};

static void indoor_light(Lighting *l)
{
   static const float fog[3] = {0.035f, 0.028f, 0.022f}, floorAmb[3] = {0.52f, 0.46f, 0.40f}; // keeps dungeons and the keep readable
   const float up[3] = {0.25f, 0.9f, 0.35f};
   memcpy(l->sunDir, up, 12);
   for (int i = 0; i < 3; i++) {
      l->ambient[i] = gIndoorAmbient[i] * 1.8f + 0.11f;
      l->sun[i] = gIndoorDirect[i] * 1.3f + 0.06f; // daylight through the high windows
   }
   lift(l->ambient, floorAmb);
   memcpy(l->fog, fog, 12);
}

// ---------------------------------------------------------------------------------------
// Point lights: Skyrim's placed lights, plus a light for every flame that has none of its own.

typedef struct {
   float pos[3], radius, colour[3];
   uint32_t flags;
   int light, fire;   // where it came from (-1 neither): quests switch them off
} LightSource;

static const Objects *gLightObjects;

static LightSource *gLights;
static float gLightBoost = 1.0f; // brighter torches and braziers indoors
static uint32_t gLightCount;

static void free_lights(void)
{
   free(gLights);
   gLights = NULL;
   gLightCount = 0;
   gLightObjects = NULL;
}

static void build_lights(const Objects *o)
{
   free_lights();
   gLights = malloc((o->lightCount + o->fireCount + 1) * sizeof(LightSource));
   if (!gLights) return;
   for (uint32_t i = 0; i < o->lightCount; i++) {
      const ObjLight *s = &o->lights[i];
      LightSource *d = &gLights[gLightCount++];
      memcpy(d->pos, s->position, 12);
      d->radius = s->radius;
      memcpy(d->colour, s->colour, 12);
      d->flags = s->flags;
      d->light = (int)i;
      d->fire = -1;
   }
   uint32_t placed = gLightCount;
   for (uint32_t i = 0; i < o->fireCount; i++) {
      const ObjFire *f = &o->fires[i];
      float at[3] = {f->position[0], f->position[1] + f->height * 0.6f, f->position[2]};
      int lit = 0;
      for (uint32_t k = 0; k < placed && !lit; k++) {
         float dx = gLights[k].pos[0] - at[0], dy = gLights[k].pos[1] - at[1], dz = gLights[k].pos[2] - at[2];
         lit = dx * dx + dy * dy + dz * dz < 4.0f * 4.0f;
      }
      if (lit) continue;
      LightSource *d = &gLights[gLightCount++];
      memcpy(d->pos, at, 12);
      d->radius = 5.0f + f->height * 3.0f;
      d->colour[0] = 1.0f; d->colour[1] = 0.62f; d->colour[2] = 0.30f;
      d->flags = 0x8;
      d->light = -1;
      d->fire = (int)i;
   }
   gLightObjects = o;
}

// Round 20's lighting, cheaper on both processors:
//  - which lights are used is worked out only every few frames (it walks every light in the
//    area); in between the chosen ones just flicker and fade where they are;
//  - the nearest light is shaded per pixel, the others per vertex (the shaders);
//  - lights near the camera that miss out still count: their glow is folded into the
//    ambient light (a cheap "light probe"), so a room does not go darker for having fewer.
#define LIGHT_REPICK 4 // frames between choosing again
static int gChosen[MAX_LIGHTS], gChosenCount, gChosenMax = -1, gPickFrame;
static const LightSource *gChosenFrom;
static float gProbe[3];

static float light_flicker(const LightSource *s, uint32_t i, float time)
{
   float ph = (float)i * 1.731f;
   if (s->flags & 0x8) return 0.86f + 0.08f * sinf(time * 11.0f + ph) + 0.06f * sinf(time * 23.0f + ph * 2.0f);
   if (s->flags & 0x40) return 0.9f + 0.1f * sinf(time * 3.0f + ph);
   if (s->flags & 0x80) return 0.75f + 0.25f * sinf(time * 2.0f + ph);
   return 1.0f;
}

static int light_off(const LightSource *s)
{
   const Objects *o = gLightObjects;
   return o && ((s->light >= 0 && o->lightOff && o->lightOff[s->light]) || (s->fire >= 0 && o->fireOff && o->fireOff[s->fire]));
}

static void choose_lights(Lighting *l, const float cam[3], float time, int max)
{
   l->lightCount = 0;
   if (max > MAX_LIGHTS) max = MAX_LIGHTS;
   if (gChosenFrom != gLights || gChosenMax != max || ++gPickFrame >= LIGHT_REPICK) {
      gPickFrame = 0;
      gChosenFrom = gLights;
      gChosenMax = max;
      gChosenCount = 0;
      float keyOf[MAX_LIGHTS];
      float probe[3] = {0, 0, 0};
      for (uint32_t i = 0; i < gLightCount; i++) {
         const LightSource *s = &gLights[i];
         if (light_off(s)) continue; // switched off by a quest (Helgen before the attack)
         float dx = s->pos[0] - cam[0], dy = s->pos[1] - cam[1], dz = s->pos[2] - cam[2];
         float dist = sqrtf(dx * dx + dy * dy + dz * dz), key = dist - s->radius;
         if (key > LIGHT_REACH) continue;
         int n = gChosenCount, at = -1;
         if (n < max || (max > 0 && key < keyOf[n - 1])) {
            at = n < max ? n : max - 1;
            if (n == max) {
               // The one pushed off the end goes into the probe instead.
               const LightSource *out = &gLights[gChosen[n - 1]];
               float ox = out->pos[0] - cam[0], oy = out->pos[1] - cam[1], oz = out->pos[2] - cam[2];
               float w = 1.0f - sqrtf(ox * ox + oy * oy + oz * oz) / (out->radius * 1.6f);
               if (w > 0.0f) for (int k = 0; k < 3; k++) probe[k] += out->colour[k] * w * w;
            }
            while (at > 0 && keyOf[at - 1] > key) {
               keyOf[at] = keyOf[at - 1];
               gChosen[at] = gChosen[at - 1];
               at--;
            }
            keyOf[at] = key;
            gChosen[at] = (int)i;
            if (n < max) gChosenCount++;
         } else {
            float w = 1.0f - dist / (s->radius * 1.6f);
            if (w > 0.0f) for (int k = 0; k < 3; k++) probe[k] += s->colour[k] * w * w;
         }
      }
      for (int k = 0; k < 3; k++) gProbe[k] = fminf(0.14f, probe[k] * 0.22f * gLightBoost);
   }
   for (int c = 0; c < gChosenCount; c++) {
      const LightSource *s = &gLights[gChosen[c]];
      if (light_off(s)) continue;
      float dx = s->pos[0] - cam[0], dy = s->pos[1] - cam[1], dz = s->pos[2] - cam[2];
      float key = sqrtf(dx * dx + dy * dy + dz * dz) - s->radius;
      // Fade out towards the edge of the reach, so lights never pop.
      float fade = (LIGHT_REACH - key) / 15.0f;
      fade = fade > 1.0f ? 1.0f : fade < 0.0f ? 0.0f : fade;
      int at = l->lightCount++;
      memcpy(l->lightPos[at], s->pos, 12);
      l->lightPos[at][3] = s->radius;
      float f = light_flicker(s, (uint32_t)gChosen[c], time) * fade * gLightBoost;
      for (int k = 0; k < 3; k++) l->lightColour[at][k] = s->colour[k] * f;
      l->lightColour[at][3] = 0.0f;
   }
   for (int k = 0; k < 3; k++) l->ambient[k] = fminf(1.0f, l->ambient[k] + gProbe[k]);
}

// ---------------------------------------------------------------------------------------
// Title menu and loading screen

static const char *kTips[] = {
   "Walk with the left stick and look around with the right.",
   "Hold L to sprint and press X to jump. A talks, opens doors and takes things.",
   "ZR swings your sword. ZL casts the spell in your left hand (Flames to begin with).",
   "B opens the Character Menu: Skills, Magic, Items and the Map. - waits.",
   "Click the right stick to see yourself in third person; click the left stick to sneak.",
   "Merchants trade while their shops are open. Ask them what they have for sale.",
   "Walk south past the edge of the hold to reach Riverwood, and on to Helgen.",
   "Tap the GamePad map to set a marker; it shows on your compass.",
   "Dragonsreach, the Jarl's hall, is at the top of the city.",
   "Draw distance, grass, lights and the time of day are under Options.",
   "Everything you see here comes from your own copy of Skyrim.",
   "Save and load any time from the GamePad, except during scenes.",
   "Your journal on the GamePad lists your quests; their markers show on the compass.",
};

// The title menu: "Continue" appears when there is a saved game.
enum { MENU_CONTINUE, MENU_NEW, MENU_LOAD, MENU_OPTIONS, MENU_QUIT };
static const char *gMenu[5];
static int gMenuAction[5], gMenuCount;
#define MENU_ITEMS gMenuCount
#define kMenu gMenu

static float gLoadFraction;
static const char *gLoadStatus = "";
static OSTime gLastLoadFrame;

static void centred(float width, float y, float size, uint32_t rgba, const char *text)
{
   ui_text((width - ui_text_width(size, text)) * 0.5f, y, size, rgba, text);
}

// Skyrim's emblem (logo.bin from wiiu-pack: the dragon of its menu, drawn in silver).
static GX2Texture gLogo;
static int gLogoReady;

static void logo_load(const char *sd)
{
   char path[256];
   snprintf(path, sizeof(path), "%s/wiiu/mudcrab/logo.bin", sd);
   uint32_t size = 0;
   uint8_t *d = read_file_progress(path, &size, NULL, 0, 0, NULL);
   if (!d) return;
   if (size > 20 && memcmp(d, "MCWL", 4) == 0 && be32(d + 4) == 1) {
      uint32_t w = be32(d + 8), h = be32(d + 12), mips = be32(d + 16), bytes = 0;
      for (uint32_t l = 0; l < mips; l++) bytes += bc_level_bytes(w, h, l, 16);
      if (20 + bytes <= size && !upload_bc_texture(&gLogo, GX2_SURFACE_DIM_TEXTURE_2D, GX2_SURFACE_FORMAT_UNORM_BC3, w, h, 1, mips, d + 20))
         gLogoReady = 1;
   }
   free(d);
}

// Letters spread apart, as Skyrim sets its title.
static void spaced(float cx, float y, float size, float gap, uint32_t rgba, const char *text)
{
   float total = 0.0f;
   char one[2] = {0, 0};
   for (const char *c = text; *c; c++) {
      one[0] = *c;
      total += ui_text_width(size, one) + (c[1] ? gap : 0.0f);
   }
   float x = cx - total * 0.5f;
   for (const char *c = text; *c; c++) {
      one[0] = *c;
      x += ui_text(x, y, size, rgba, one) + gap;
   }
}

// The emblem and the name: big on the title screen, small in a corner while loading.
static void draw_title(float w, float h)
{
   float s = h / 720.0f;
   float lh = h * 0.56f, lw = lh * 384.0f / 720.0f;
   if (gLogoReady) ui_image(&gLogo, (w - lw) * 0.5f, h * 0.07f, lw, lh);
   spaced(w * 0.5f, h * 0.07f + lh + 18 * s, 46 * s, 14 * s, 0xD8D4CCFF, "SKYRIM");
}

// Screen rectangle of menu item `i`: Skyrim's list, low on the left.
static void menu_item_rect(int i, float w, float h, float *x, float *y, float *iw, float *ih)
{
   float s = h / 720.0f;
   *iw = 300 * s;
   *ih = 40 * s;
   *x = 70 * s;
   *y = h - 70 * s - (MENU_ITEMS - i) * 42 * s;
}

static void draw_menu(UiTarget target, float w, float h, int selected)
{
   float s = h / 720.0f;
   ui_begin(target, w, h);
   draw_title(w, h);
   for (int i = 0; i < MENU_ITEMS; i++) {
      float x, y, iw, ih;
      menu_item_rect(i, w, h, &x, &y, &iw, &ih);
      int on = i == selected;
      if (on) ui_rect(x - 22 * s, y + ih * 0.5f - 1 * s, 12 * s, 2 * s, 0xD8D4CCFF); // a short bar before the choice
      ui_text(x, y + (ih - 24 * s) * 0.5f, 24 * s, on ? 0xF4F1EAFF : 0x7E7A72FF, kMenu[i]);
   }
   ui_end();
}

static void draw_loading(UiTarget target, float w, float h, int tip)
{
   float s = h / 720.0f;
   ui_begin(target, w, h);
   // Skyrim's loading screen: a tip at the bottom, the emblem small in the corner.
   float lh = 90 * s, lw = lh * 384.0f / 720.0f;
   if (gLogoReady) ui_image(&gLogo, w - lw - 50 * s, h - lh - 40 * s, lw, lh);
   ui_rect(w * 0.2f, h * 0.86f, w * 0.6f, 2 * s, 0x1E1E1EFF);
   ui_rect(w * 0.2f, h * 0.86f, w * 0.6f * gLoadFraction, 2 * s, 0xBDB8ACFF);
   centred(w, h * 0.86f - 40 * s, 20 * s, 0x8A867CFF, gLoadStatus);
   centred(w, h * 0.86f + 22 * s, 18 * s, 0xBDB8ACFF, kTips[tip]);
   ui_end();
}

static void present_2d(void (*draw)(UiTarget, float, float, int), int arg)
{
   vgfx_begin_render();
   vgfx_begin_render_tv();
   vgfx_clear_colour(0.0f, 0.0f, 0.0f, 1.0f);
   draw(UI_TV, 1280.0f, 720.0f, arg);
   vgfx_finish_render_tv();
   vgfx_begin_render_drc();
   vgfx_clear_colour(0.0f, 0.0f, 0.0f, 1.0f);
   draw(UI_DRC, 854.0f, 480.0f, arg);
   vgfx_finish_render_drc();
   vgfx_finish_render();
}

static void loading_progress(float fraction, const char *status)
{
   gLoadFraction = fraction < 0 ? 0 : fraction > 1 ? 1 : fraction;
   if (status) gLoadStatus = status;
   music_update();
   OSTime now = OSGetSystemTime();
   if (gLoadFraction < 1.0f && OSTicksToMilliseconds(now - gLastLoadFrame) < 33) return; // ~30 fps is plenty
   gLastLoadFrame = now;
   WHBProcIsRunning(); // keep the system responsive while loading
   present_2d(draw_loading, (int)(OSTicksToSeconds(now) / 6) % (int)(sizeof(kTips) / sizeof(kTips[0])));
}

static int read_pad(VPADStatus *pad)
{
   VPADReadError err;
   memset(pad, 0, sizeof(*pad));
   if (VPADRead(VPAD_CHAN_0, pad, 1, &err) <= 0 || err != VPAD_READ_SUCCESS) {
      memset(pad, 0, sizeof(*pad));
      return 0;
   }
   return 1;
}

// ---------------------------------------------------------------------------------------
// Options: one row per setting, left/right (or a tap on either side) to change it.

#define OPTION_ROWS (OPT_COUNT + 1) // the settings, then "Back"

static void option_row_rect(int i, float w, float h, float *x, float *y, float *rw, float *rh)
{
   float s = h / 720.0f;
   *rw = 860 * s;
   *rh = 33 * s;
   *x = (w - *rw) * 0.5f;
   *y = 104 * s + i * 35 * s;
}

static void draw_options(UiTarget target, float w, float h, int selected)
{
   float s = h / 720.0f;
   ui_begin(target, w, h);
   centred(w, 30 * s, 36 * s, 0xEDE8DCFF, "OPTIONS");
   ui_rect(w * 0.5f - 300 * s, 84 * s, 600 * s, 2 * s, 0x5A564EFF);
   for (int i = 0; i < OPTION_ROWS; i++) {
      float x, y, rw, rh;
      option_row_rect(i, w, h, &x, &y, &rw, &rh);
      int on = i == selected;
      if (on) ui_rect(x, y, rw, rh, 0x2E2A22E0);
      float ts = 21 * s, ty = y + (rh - ts) * 0.5f;
      uint32_t col = on ? 0xF4EFE2FF : 0x9A958CFF;
      if (i == OPT_COUNT) {
         centred(w, ty, ts, col, "Back");
         continue;
      }
      ui_text(x + 24 * s, ty, ts, col, settings_name((Option)i));
      const char *v = settings_choice((Option)i, gSettings.value[i]);
      float vw = ui_text_width(ts, v), vx = x + rw - 60 * s - vw;
      ui_text(vx, ty, ts, on ? 0xFFFFFFFF : 0xC8BFA4FF, v);
      if (on) {
         ui_text(vx - 34 * s, ty, ts, 0xC8BFA4FF, "<");
         ui_text(x + rw - 40 * s, ty, ts, 0xC8BFA4FF, ">");
      }
   }
   centred(w, h * 0.94f, 16 * s, 0x6E6A62FF,
           target == UI_DRC ? "Tap the left or right of an option to change it" : "Left / right to change, B to go back");
   ui_end();
}

static void change_option(int row, int step)
{
   if (row >= OPT_COUNT) return;
   int n = settings_choices((Option)row);
   gSettings.value[row] = (gSettings.value[row] + step + n) % n;
}

static void run_options(const char *sd)
{
   int selected = 0, stickHeldY = 0, stickHeldX = 0, underFinger = -1;
   float fingerX = 0;
   while (WHBProcIsRunning()) {
      music_update();
      VPADStatus pad;
      read_pad(&pad);
      int up = pad.trigger & (VPAD_BUTTON_UP | VPAD_STICK_L_EMULATION_UP);
      int down = pad.trigger & (VPAD_BUTTON_DOWN | VPAD_STICK_L_EMULATION_DOWN);
      int left = pad.trigger & (VPAD_BUTTON_LEFT | VPAD_STICK_L_EMULATION_LEFT);
      int right = pad.trigger & (VPAD_BUTTON_RIGHT | VPAD_STICK_L_EMULATION_RIGHT);
      if (!up && !down) {
         if (pad.leftStick.y > 0.6f && !stickHeldY) up = 1;
         if (pad.leftStick.y < -0.6f && !stickHeldY) down = 1;
      }
      if (!left && !right) {
         if (pad.leftStick.x < -0.6f && !stickHeldX) left = 1;
         if (pad.leftStick.x > 0.6f && !stickHeldX) right = 1;
      }
      stickHeldY = fabsf(pad.leftStick.y) > 0.4f;
      stickHeldX = fabsf(pad.leftStick.x) > 0.4f;
      if (up) selected = (selected + OPTION_ROWS - 1) % OPTION_ROWS;
      if (down) selected = (selected + 1) % OPTION_ROWS;
      if (left) change_option(selected, -1);
      if (right) change_option(selected, 1);
      int back = (pad.trigger & (VPAD_BUTTON_B | VPAD_BUTTON_PLUS)) != 0;
      if (pad.trigger & VPAD_BUTTON_A) {
         if (selected == OPT_COUNT) back = 1;
         else change_option(selected, 1);
      }

      VPADTouchData touch;
      VPADGetTPCalibratedPointEx(VPAD_CHAN_0, VPAD_TP_854X480, &touch, &pad.tpNormal);
      if (touch.touched && touch.validity == 0) {
         underFinger = -1;
         for (int i = 0; i < OPTION_ROWS; i++) {
            float x, y, w, h;
            option_row_rect(i, 854.0f, 480.0f, &x, &y, &w, &h);
            if (touch.x >= x && touch.x <= x + w && touch.y >= y && touch.y <= y + h) underFinger = i;
         }
         if (underFinger >= 0) selected = underFinger;
         fingerX = touch.x;
      } else if (!touch.touched && underFinger >= 0) {
         if (underFinger == OPT_COUNT) back = 1;
         else change_option(underFinger, fingerX < 854.0f * 0.5f ? -1 : 1);
         underFinger = -1;
      }
      if (back) break;
      present_2d(draw_options, selected);
   }
   settings_save(sd);
}

static int save_exists(const char *sd);
static int run_load_list(const char *sd);
static const char *save_path_of(int i);
static char gNextLoad[160]; // the save to load (Continue, Load, or a death)

// Shows the title menu (and the options from it). Returns MENU_NEW, MENU_CONTINUE or MENU_QUIT.
static int run_menu(const char *sd)
{
   int selected = 0, stickHeld = 0, underFinger = -1;
   gMenuCount = 0;
   int saves = save_exists(sd);
   if (saves) {
      gMenu[gMenuCount] = "CONTINUE";
      gMenuAction[gMenuCount++] = MENU_CONTINUE;
   }
   gMenu[gMenuCount] = "NEW";
   gMenuAction[gMenuCount++] = MENU_NEW;
   if (saves) {
      gMenu[gMenuCount] = "LOAD";
      gMenuAction[gMenuCount++] = MENU_LOAD;
   }
   gMenu[gMenuCount] = "SETTINGS";
   gMenuAction[gMenuCount++] = MENU_OPTIONS;
   gMenu[gMenuCount] = "QUIT";
   gMenuAction[gMenuCount++] = MENU_QUIT;
   while (WHBProcIsRunning()) {
      music_update();
      VPADStatus pad;
      read_pad(&pad);
      int up = pad.trigger & (VPAD_BUTTON_UP | VPAD_STICK_L_EMULATION_UP);
      int down = pad.trigger & (VPAD_BUTTON_DOWN | VPAD_STICK_L_EMULATION_DOWN);
      if (!up && !down) { // the stick, with one move per push
         if (pad.leftStick.y > 0.6f && !stickHeld) up = 1;
         if (pad.leftStick.y < -0.6f && !stickHeld) down = 1;
      }
      stickHeld = fabsf(pad.leftStick.y) > 0.4f;
      if (up) selected = (selected + MENU_ITEMS - 1) % MENU_ITEMS;
      if (down) selected = (selected + 1) % MENU_ITEMS;
      if (up || down) sfx_play("ui_move", NULL, 0.6f);
      int chosen = (pad.trigger & VPAD_BUTTON_A) != 0;

      // Touch: highlight on press, choose on release over the same option.
      VPADTouchData touch;
      VPADGetTPCalibratedPointEx(VPAD_CHAN_0, VPAD_TP_854X480, &touch, &pad.tpNormal);
      if (touch.touched && touch.validity == 0) {
         underFinger = -1;
         for (int i = 0; i < MENU_ITEMS; i++) {
            float x, y, w, h;
            menu_item_rect(i, 854.0f, 480.0f, &x, &y, &w, &h);
            if (touch.x >= x && touch.x <= x + w && touch.y >= y && touch.y <= y + h) underFinger = i;
         }
         if (underFinger >= 0) selected = underFinger;
      } else if (!touch.touched && underFinger >= 0) {
         chosen = 1; // lifted off over an option
         underFinger = -1;
      }

      if (chosen) {
         sfx_play("ui_ok", NULL, 0.7f);
         if (gMenuAction[selected] == MENU_OPTIONS) {
            run_options(sd);
            continue;
         }
         if (gMenuAction[selected] == MENU_LOAD) {
            int pick = run_load_list(sd);
            if (pick < 0) continue;
            snprintf(gNextLoad, sizeof(gNextLoad), "%s", save_path_of(pick));
            return MENU_LOAD;
         }
         if (gMenuAction[selected] == MENU_CONTINUE && saves)
            snprintf(gNextLoad, sizeof(gNextLoad), "%s", save_path_of(0)); // the newest
         return gMenuAction[selected];
      }
      present_2d(draw_menu, selected);
   }
   return MENU_QUIT;
}

// ---------------------------------------------------------------------------------------

static void show_error(const char *message)
{
   // The log console needs the screen, so shut graphics down first.
   ui_free();
   vgfx_shutdown();
   WHBLogConsoleInit();
   WHBLogPrintf("Mudcrab Wii U could not start:");
   WHBLogPrintf("%s", message);
   WHBLogPrintf(" ");
   WHBLogPrintf("Press HOME to quit.");
   while (WHBProcIsRunning()) {
      WHBLogConsoleDraw();
      OSSleepTicks(OSMillisecondsToTicks(100));
   }
   WHBLogConsoleFree();
}

static void quit(void)
{
   music_shutdown();
   WHBUnmountSdCard();
   WHBProcShutdown();
}

// ---------------------------------------------------------------------------------------
// Areas: the packs the packer wrote (areas.txt): open-world regions (Whiterun Hold, Riverwood,
// Helgen), the city inside Whiterun's walls, and interiors (Dragonsreach, the shops, the inns).

#define MAX_AREAS 4096  // the full map: tiles of the open world, the cities, every interior
#define MAX_POIS 4096
#define REGION_EDGE 14.0f   // render units from a region's edge where the next one takes over
#define PRELOAD_EDGE 170.0f // ...and where it starts being read in the background (~2.5 cells)
// The full map's tiles: each owns a core of cells and shares a margin of 3 cells (192 units)
// with its neighbours. The tile ahead is read while the player walks; it takes over a few
// steps past the core's edge, or (if it is still being read) before the margin runs out.
#define TILE_LOOKAHEAD 120.0f
#define TILE_SWAP 8.0f
#define TILE_FORCE 150.0f

typedef struct {
   char prefix[32], name[64], kind[12], music[12];
   float bounds[4];        // render space: min x, min z, max x, max z (open world only)
   float ambient[3], direct[3];
   int world;              // the worldspace (an interior: the one it is entered from)
   int hasCore;            // a tile of the full map: the part of it that is its own
   float core[4];
} AreaInfo;

typedef struct {
   int area;
   int kind;               // Skyrim's map marker type: 1 city, 2 town, 3 settlement, 4 cave...
   uint32_t key;           // stays the same when the game is packed again (for saves)
   char name[48];
   float pos[3];
} Poi;

static AreaInfo gAreas[MAX_AREAS];
static int gAreaCount;
static Poi gPois[MAX_POIS];
static int gPoiCount;

static int area_is_interior(int a) { return a >= 0 && a < gAreaCount && strcmp(gAreas[a].kind, "interior") == 0; }
static int area_is_region(int a) { return a >= 0 && a < gAreaCount && strcmp(gAreas[a].kind, "world") == 0; }

// Splits `line` at tabs, keeping empty fields. Returns the number of fields.
static int split_tabs(char *line, char **out, int max)
{
   int n = 0;
   char *p = line;
   while (n < max) {
      out[n++] = p;
      char *t = strchr(p, '\t');
      if (!t) break;
      *t = 0;
      p = t + 1;
   }
   char *nl = strpbrk(out[n - 1], "\r\n");
   if (nl) *nl = 0;
   return n;
}

static void load_areas(const char *sd)
{
   gAreaCount = gPoiCount = 0;
   char path[256], line[512];
   snprintf(path, sizeof(path), "%s/wiiu/mudcrab/areas.txt", sd);
   // Read whole (the full map's list is long: line by line from the card is slow).
   uint32_t size = 0;
   uint8_t *text = read_file_progress(path, &size, NULL, 0, 0, NULL);
   if (text) {
      uint32_t at = 0;
      while (at < size) {
         uint32_t len = 0;
         while (at < size && text[at] != '\n' && len < sizeof(line) - 2) line[len++] = (char)text[at++];
         while (at < size && text[at] != '\n') at++; // (a line too long for the buffer: the rest dropped)
         at++;
         line[len++] = '\n';
         line[len] = 0;
         char *fld[12];
         if (line[0] == '#') continue;
         int n = split_tabs(line, fld, 12);
         if (n >= 10 && strcmp(fld[0], "area") == 0 && gAreaCount < MAX_AREAS) {
            AreaInfo *a = &gAreas[gAreaCount];
            memset(a, 0, sizeof(*a));
            snprintf(a->prefix, sizeof(a->prefix), "%s", fld[2]);
            snprintf(a->name, sizeof(a->name), "%s", fld[3]);
            snprintf(a->kind, sizeof(a->kind), "%s", fld[4]);
            snprintf(a->music, sizeof(a->music), "%s", fld[5]);
            sscanf(fld[7], "%f %f %f %f", &a->bounds[0], &a->bounds[1], &a->bounds[2], &a->bounds[3]);
            sscanf(fld[8], "%f %f %f", &a->ambient[0], &a->ambient[1], &a->ambient[2]);
            sscanf(fld[9], "%f %f %f", &a->direct[0], &a->direct[1], &a->direct[2]);
            a->world = atoi(fld[6]);
            gAreaCount++;
         } else if (n >= 3 && strcmp(fld[0], "core") == 0) {
            int i = atoi(fld[1]);
            if (i >= 0 && i < gAreaCount &&
                sscanf(fld[2], "%f %f %f %f", &gAreas[i].core[0], &gAreas[i].core[1], &gAreas[i].core[2], &gAreas[i].core[3]) == 4)
               gAreas[i].hasCore = 1;
         } else if (n >= 5 && strcmp(fld[0], "poi") == 0 && gPoiCount < MAX_POIS) {
            Poi *p = &gPois[gPoiCount++];
            p->area = atoi(fld[1]);
            snprintf(p->name, sizeof(p->name), "%s", fld[2]);
            p->pos[0] = (float)atof(fld[3]);
            p->pos[1] = n >= 7 ? (float)atof(fld[6]) : 0.0f;
            p->pos[2] = (float)atof(fld[4]);
            p->kind = n >= 6 ? atoi(fld[5]) : 0;
            uint32_t h = 0x811C9DC5u;
            for (const char *c = p->name; *c; c++) h = (h ^ (uint8_t)*c) * 0x01000193u;
            p->key = h ^ ((uint32_t)(int)p->pos[0] * 2654435761u) ^ ((uint32_t)(int)p->pos[2] * 40503u);
            if (p->area < 0 || p->area >= gAreaCount) gPoiCount--; // names no area listed above it
         }
      }
      free(text);
   }
   if (gAreaCount == 0) { // an older pack: the three areas it always had
      static const char *prefixes[3] = {"", "whiterun_", "dragonsreach_"}, *names[3] = {"Whiterun Hold", "Whiterun", "Dragonsreach"};
      static const char *kinds[3] = {"world", "city", "interior"}, *music[3] = {"explore", "town", "town"};
      for (int i = 0; i < 3; i++) {
         AreaInfo *a = &gAreas[gAreaCount++];
         memset(a, 0, sizeof(*a));
         snprintf(a->prefix, sizeof(a->prefix), "%s", prefixes[i]);
         snprintf(a->name, sizeof(a->name), "%s", names[i]);
         snprintf(a->kind, sizeof(a->kind), "%s", kinds[i]);
         snprintf(a->music, sizeof(a->music), "%s", music[i]);
         a->ambient[0] = 0.3f; a->ambient[1] = 0.27f; a->ambient[2] = 0.24f;
      }
   }
}

// Each area's files sit in a folder of their own, areas/<prefix without its "_">/ ("_" for the
// one with no prefix). Packs from before that kept them all in one folder (gFlatAreas).
static int gFlatAreas;
static void area_file(char *out, size_t n, int area, const char *what)
{
   const char *p = area >= 0 && area < gAreaCount ? gAreas[area].prefix : "";
   if (gFlatAreas) {
      snprintf(out, n, "%s%s", p, what);
      return;
   }
   int len = (int)strlen(p);
   if (len > 0 && p[len - 1] == '_') len--;
   if (len == 0) snprintf(out, n, "areas/_/%s", what);
   else snprintf(out, n, "areas/%.*s/%s", len, p, what);
}

static void detect_area_layout(const char *sd)
{
   gFlatAreas = 0;
   char file[96], path[256];
   area_file(file, sizeof(file), 0, "terrain.bin");
   snprintf(path, sizeof(path), "%s/wiiu/mudcrab/%s", sd, file);
   FILE *f = fopen(path, "rb");
   if (f) {
      fclose(f);
      return;
   }
   snprintf(path, sizeof(path), "%s/wiiu/mudcrab/terrain.bin", sd);
   f = fopen(path, "rb");
   if (f) {
      fclose(f);
      gFlatAreas = 1;
   }
}

static MusicMode area_music(int area)
{
   return area >= 0 && area < gAreaCount && strcmp(gAreas[area].music, "explore") == 0 ? MUSIC_EXPLORE : MUSIC_TOWN;
}

typedef struct {
   int area;
   Terrain terrain;
   Objects objects;
   Actors actors;
   Dialogue dialogue;
   Shops shops;
   LootTable loot;           // chests to search, things lying about
   NavMesh nav;              // where people walk (followers, the quests' people, the carts)
   const char *actorProblem; // NPCs failed to load (the area still works without them)
} World;

static void pull_lever(World *w, LootLever *lv, const float from[3]);
static void loading_progress(float fraction, const char *status);

static int area_packed(const char *sd, int area)
{
   if (area < 0 || area >= gAreaCount) return 0;
   char file[96], path[256];
   area_file(file, sizeof(file), area, "terrain.bin");
   snprintf(path, sizeof(path), "%s/wiiu/mudcrab/%s", sd, file);
   FILE *f = fopen(path, "rb");
   if (f) fclose(f);
   return f != NULL;
}

// What an area holds of its own (no shared state): safe to free while another area is shown.
static void free_area_data(World *w)
{
   shops_free(&w->shops);
   loot_free(&w->loot);
   dialogue_free(&w->dialogue);
   actors_free(&w->actors);
   navmesh_free(&w->nav);
   objects_free(&w->objects);
   terrain_free(&w->terrain);
}

static void free_area(World *w)
{
   vgfx_wait_idle(); // the GPU may still be drawing the last frame from it
   voice_stop();
   grass_free();
   water_free();
   free_lights();
   free_area_data(w);
}

static void no_progress(float fraction, const char *status) { (void)fraction; (void)status; }

// Reads an area into `w`: its land, objects, people and what they say. Touches nothing shared,
// so it can run on the loader core while another area is being played (`background`).
static const char *load_area_data(World *w, const char *sd, int area, const char *status, int background)
{
   ProgressFn progress = background ? no_progress : loading_progress;
   memset(w, 0, sizeof(*w));
   w->area = area;
   char file[96];
   progress(0.0f, status);
   area_file(file, sizeof(file), area, "terrain.bin");
   const char *error = terrain_load(&w->terrain, sd, file, progress, 0.0f, 0.3f);
   area_file(file, sizeof(file), area, "objects.bin");
   if (!error) error = objects_load(&w->objects, sd, file, progress, 0.3f, 0.9f);
   if (!error && settings_npcs()) {
      progress(0.92f, "Waking the townsfolk");
      area_file(file, sizeof(file), area, "actors.bin");
      w->actorProblem = actors_load(&w->actors, sd, file, &w->terrain, &w->objects);
      if (!w->actorProblem && w->actors.loaded) {
         area_file(file, sizeof(file), area, "dialogue.bin");
         const char *d = dialogue_load(&w->dialogue, sd, file);
         if (d) w->actorProblem = d;
         else if (w->dialogue.loaded && w->dialogue.actorCount != w->actors.actorCount) {
            dialogue_free(&w->dialogue); // from a different pack run than the people
            w->actorProblem = "The dialogue and the people were packed separately: copy both again";
         }
         area_file(file, sizeof(file), area, "shops.bin");
         const char *s = shops_load(&w->shops, sd, file);
         if (s) w->actorProblem = s;
         else if (w->shops.loaded && w->shops.count != w->actors.actorCount) shops_free(&w->shops);
         // Skyrim's navmesh for the area: without it people walk straight at where they go.
         area_file(file, sizeof(file), area, "navmesh.bin");
         navmesh_load(&w->nav, sd, file);
      }
   }
   if (!error) {
      area_file(file, sizeof(file), area, "loot.bin");
      if (!loot_load(&w->loot, sd, file) && w->loot.loaded) {
         for (uint32_t i = 0; i < w->loot.count; i++) {
            LootEntry *e = &w->loot.entries[i];
            e->instance = objects_named(&w->objects, e->reference);
            // Picked up (or burnt) on an earlier visit: gone from where it was.
            if (e->taken && !e->container && e->instance >= 0) objects_set_flags(&w->objects, e->instance, OBJ_GONE);
         }
         for (uint32_t i = 0; i < w->loot.leverCount; i++) {
            LootLever *lv = &w->loot.levers[i];
            lv->instance = objects_named(&w->objects, lv->reference);
            if (lv->pulled) pull_lever(w, lv, NULL);
         }
      }
   }
   // Unbound needs no keys: Helgen's doors (the keep, the cells, the storerooms) all open.
   if (!error && area >= 0 && area < gAreaCount && strncmp(gAreas[area].prefix, "helgen", 6) == 0)
      for (uint32_t d = 0; d < w->objects.openDoorCount; d++) w->objects.openDoors[d].locked = 0;
   // Banners sway in the breeze outdoors and barely stir indoors.
   w->objects.wind = area_is_interior(area) ? 0.03f : 0.28f;
   return error;
}

// Makes a loaded area the one being played (on the graphics core): its water, lights, grass.
static const char *finish_area(World *w)
{
   if (w->nav.loaded && w->actors.loaded) w->actors.nav = &w->nav; // (the World may have moved)
   const char *error = water_load(&w->terrain, &w->objects);
   build_lights(&w->objects);
   // Indoors: the cell's own light, brighter torches.
   if (area_is_interior(w->area)) {
      memcpy(gIndoorAmbient, gAreas[w->area].ambient, sizeof(gIndoorAmbient));
      memcpy(gIndoorDirect, gAreas[w->area].direct, sizeof(gIndoorDirect));
      gLightBoost = 2.0f;
   } else {
      gLightBoost = 1.0f;
   }
   grass_set_spacing(settings_grass_spacing());
   grass_init();
   return error;
}

static const char *load_area(World *w, const char *sd, int area, const char *status)
{
   const char *error = load_area_data(w, sd, area, status, 0);
   if (!error) error = finish_area(w);
   loading_progress(1.0f, "Ready");
   return error;
}

// ---------------------------------------------------------------------------------------
// The next region, read on another core while the player walks towards it, so crossing into
// it needs no loading screen (Skyrim streams its world; the console swaps whole regions).

enum { SPARE_NONE, SPARE_LOADING, SPARE_READY, SPARE_FAILED };
static World gSpare;
static volatile int gSpareState;
static int gSpareArea = -1;
static const char *gSpareError;
static const char *gSpareSd;
static OSThread gLoaderThread;
static uint8_t *gLoaderStack;
#define LOADER_STACK (512 * 1024)
static int gLoaderRunning; // created and not yet joined

static int loader_main(int argc, const char **argv)
{
   (void)argc; (void)argv;
   gSpareError = load_area_data(&gSpare, gSpareSd, gSpareArea, "", 1);
   gSpareState = gSpareError ? SPARE_FAILED : SPARE_READY;
   return 0;
}

// Starts reading `area` in the background (nothing if something is already being read).
static void spare_start(const char *sd, int area)
{
   if (gSpareState == SPARE_LOADING) return;
   if (!gLoaderStack) gLoaderStack = memalign(16, LOADER_STACK);
   if (!gLoaderStack) return;
   gSpareSd = sd;
   gSpareArea = area;
   gSpareError = NULL;
   gSpareState = SPARE_LOADING;
   memset(&gLoaderThread, 0, sizeof(gLoaderThread));
   // Core 0, below the game's own threads: it takes the time they leave.
   if (!OSCreateThread(&gLoaderThread, loader_main, 0, NULL, gLoaderStack + LOADER_STACK, LOADER_STACK, 24,
                       OS_THREAD_ATTRIB_AFFINITY_CPU0)) {
      gSpareState = SPARE_FAILED;
      return;
   }
   gfx_set_loader_thread(&gLoaderThread);
   gLoaderRunning = 1;
   OSResumeThread(&gLoaderThread);
}

// Waits for the loader to finish (if it is busy).
static void spare_join(void)
{
   if (!gLoaderRunning) return;
   int result;
   OSJoinThread(&gLoaderThread, &result);
   gLoaderRunning = 0;
   gfx_set_loader_thread(NULL);
}

// Throws away what was read (the player turned back). `wait`: even if still being read.
static void spare_drop_ex(int wait)
{
   if (gSpareState == SPARE_NONE || (gSpareState == SPARE_LOADING && !wait)) return;
   spare_join();
   while (gfx_pump(64, vgfx_frame_number())) {} // its queued copies, before its textures go
   vgfx_wait_idle();
   if (gSpareState == SPARE_READY || gSpareState == SPARE_FAILED) free_area_data(&gSpare);
   memset(&gSpare, 0, sizeof(gSpare));
   gSpareState = SPARE_NONE;
   gSpareArea = -1;
}

static void spare_drop(void) { spare_drop_ex(0); }

// The people in both regions (where they overlap) carry on as they were.
static void carry_people(const Actors *from, Actors *to)
{
   if (!from->loaded || !to->loaded) return;
   for (uint32_t i = 0; i < to->actorCount; i++) {
      Actor *n = &to->actors[i];
      if (!n->reference) continue;
      for (uint32_t k = 0; k < from->actorCount; k++) {
         const Actor *o = &from->actors[k];
         if (o->reference != n->reference) continue;
         memcpy(n->pos, o->pos, sizeof(n->pos));
         memcpy(n->home, o->home, sizeof(n->home));
         n->heading = o->heading;
         n->health = o->health;
         n->hostile = o->hostile;
         n->team = o->team;
         n->hidden = o->hidden;
         n->foe = -1;
         if (o->state == ST_DEAD) {
            n->state = ST_DEAD;
            n->anim = n->prevAnim = n->anims[AN_DEATH];
            n->animTime = n->prevTime = 1000.0f; // lying where they fell
         }
         break;
      }
   }
}

// A lever or pull chain works its gates: doors swing open, portcullises lift away.
static void pull_lever(World *w, LootLever *lv, const float from[3])
{
   lv->pulled = 1;
   for (uint32_t k = 0; k < lv->childCount; k++) {
      int inst = objects_named(&w->objects, w->loot.children[lv->firstChild + k]);
      if (inst < 0) continue;
      int door = objects_door_of_instance(&w->objects, inst);
      if (door >= 0) {
         w->objects.openDoors[door].locked = 0;
         objects_door_open_from(&w->objects, door, from);
      } else {
         objects_set_flags(&w->objects, inst, OBJ_GONE);
      }
      if (from) sfx_play("gate_open", w->objects.instances[inst].centre, 1.0f);
   }
}

// The lever or pull chain the player looks at, within reach, or -1.
static int lever_at(const World *w, const float eye[3], const float dir[3], float reach)
{
   int best = -1;
   float bestT = 1e9f;
   for (uint32_t i = 0; i < w->loot.leverCount; i++) {
      const LootLever *lv = &w->loot.levers[i];
      if (lv->instance < 0 || (uint32_t)lv->instance >= w->objects.instanceCount) continue;
      const ObjInstance *in = &w->objects.instances[lv->instance];
      float c[3] = {in->centre[0] - eye[0], in->centre[1] - eye[1], in->centre[2] - eye[2]};
      float t = c[0] * dir[0] + c[1] * dir[1] + c[2] * dir[2];
      float r = fmaxf(in->radius, 0.35f);
      if (t < 0.0f || t - r > reach) continue;
      if (c[0] * c[0] + c[1] * c[1] + c[2] * c[2] - t * t > r * r) continue;
      if (t < bestT) {
         bestT = t;
         best = (int)i;
      }
   }
   return best;
}

// The chest or loose item the player looks at, within reach: its loot entry, or -1.
static int loot_at(const World *w, const float eye[3], const float dir[3], float reach)
{
   int best = -1;
   float bestT = 1e9f;
   for (uint32_t i = 0; i < w->loot.count; i++) {
      const LootEntry *e = &w->loot.entries[i];
      if (e->web || e->instance < 0 || (uint32_t)e->instance >= w->objects.instanceCount || (e->taken && !e->container)) continue;
      const ObjInstance *in = &w->objects.instances[e->instance];
      float c[3] = {in->centre[0] - eye[0], in->centre[1] - eye[1], in->centre[2] - eye[2]};
      float t = c[0] * dir[0] + c[1] * dir[1] + c[2] * dir[2];
      float r = fmaxf(in->radius, 0.25f);
      if (t < 0.0f || t - r > reach) continue;
      float d2 = c[0] * c[0] + c[1] * c[1] + c[2] * c[2] - t * t;
      if (d2 > r * r * 0.8f) continue;
      if (t < bestT) {
         bestT = t;
         best = (int)i;
      }
   }
   return best;
}

static void door_prompt(int from, int to, char *out, size_t n)
{
   if (area_is_interior(to)) snprintf(out, n, "Enter %s", gAreas[to].name);
   else if (area_is_interior(from)) snprintf(out, n, "Leave %s", gAreas[from].name);
   else if (to >= 0 && to < gAreaCount && strcmp(gAreas[to].kind, "city") == 0) snprintf(out, n, "Enter %s", gAreas[to].name);
   else if (from >= 0 && from < gAreaCount && strcmp(gAreas[from].kind, "city") == 0) snprintf(out, n, "Leave %s", gAreas[from].name);
   else snprintf(out, n, "Go to %s", to >= 0 && to < gAreaCount ? gAreas[to].name : "...");
}

// The open-world region (other than `current`) that holds (x, z) well inside its edges.
static int region_at(int current, float x, float z)
{
   int best = -1;
   float bestMargin = REGION_EDGE * 3.0f;
   for (int a = 0; a < gAreaCount; a++) {
      if (a == current || !area_is_region(a) || gAreas[a].hasCore || (current >= 0 && gAreas[a].world != gAreas[current].world)) continue;
      const float *b = gAreas[a].bounds;
      float margin = fminf(fminf(x - b[0], b[2] - x), fminf(z - b[1], b[3] - z));
      if (margin > bestMargin) {
         bestMargin = margin;
         best = a;
      }
   }
   return best;
}

// The region the player is walking towards: another region they are inside of (the one with
// the most room around them), or -1.
static int region_ahead(int current, float x, float z)
{
   int best = -1;
   float bestMargin = 0.0f;
   for (int a = 0; a < gAreaCount; a++) {
      if (a == current || !area_is_region(a) || gAreas[a].hasCore || (current >= 0 && gAreas[a].world != gAreas[current].world)) continue;
      const float *b = gAreas[a].bounds;
      float margin = fminf(fminf(x - b[0], b[2] - x), fminf(z - b[1], b[3] - z));
      if (margin > bestMargin) {
         bestMargin = margin;
         best = a;
      }
   }
   return best;
}

// The full map's tile of `world` whose core holds (x, z), or -1.
static int tile_at(int world, float x, float z)
{
   for (int a = 0; a < gAreaCount; a++) {
      const AreaInfo *ar = &gAreas[a];
      if (!ar->hasCore || ar->world != world) continue;
      if (x >= ar->core[0] && x < ar->core[2] && z >= ar->core[1] && z < ar->core[3]) return a;
   }
   return -1;
}

// How far (x, z) is outside area `a`'s core (negative: inside, by that much from its edge).
static float core_outside(int a, float x, float z)
{
   const float *c = gAreas[a].core;
   return fmaxf(fmaxf(c[0] - x, x - c[2]), fmaxf(c[1] - z, z - c[3]));
}

// ---------------------------------------------------------------------------------------
// A saved game, as Skyrim keeps them: as many saves as the player makes, a quicksave, and
// autosaves (three, taking turns) when going through doors, at quest milestones and now and
// then. Each is a text file in sd:/wiiu/mudcrab/saves/: where the player is, what they carry,
// the time of day and the quests' state. The old single save.txt still loads.

#define MAX_SAVES 64
#define SAVE_QUEST_BYTES 6144
enum { SAVE_MANUAL, SAVE_QUICK, SAVE_AUTO };

// Days since the game began (Morndas, the 17th of Last Seed, 4E 201), the areas visited and
// the places on the map found.
static int gDay;
static uint32_t gVisited[MAX_AREAS / 32];
static uint32_t gFound[MAX_POIS / 32];
static void visit(int a) { if (a >= 0 && a < MAX_AREAS) gVisited[a >> 5] |= 1u << (a & 31); }
static int was_visited(int a) { return a >= 0 && a < MAX_AREAS && ((gVisited[a >> 5] >> (a & 31)) & 1); }
static void find_poi(int i) { if (i >= 0 && i < MAX_POIS) gFound[i >> 5] |= 1u << (i & 31); }
static int poi_found(int i) { return i >= 0 && i < MAX_POIS && ((gFound[i >> 5] >> (i & 31)) & 1); }

typedef struct {
   int area;
   float feet[3], yaw, hours, health, played;
   Inventory inv;
   int hasInventory;
   int leftSpell, shout, hasMagic; // the Magic screen's choices (round 22)
   int hasQuests;
   int day;
   uint32_t visited[MAX_AREAS / 32];
   uint32_t found[MAX_POIS / 32];
   uint32_t taken[LOOT_TAKEN_MAX]; // chests searched, things picked up
   uint32_t takenCount;
   char quests[SAVE_QUEST_BYTES];
} SaveGame;

typedef struct {
   char path[160];
   char name[32];        // "Save 4", "Quicksave", "Autosave"
   char where[64];       // the area's name
   char quest[96];       // what the player was doing
   uint32_t serial;      // higher: newer
   float played;         // seconds of play
   int kind;
} SaveInfo;

// The left hand's spell (ZL; -1 empty, so ZL blocks) and the shout (R), from the Magic screen.
static Loadout gLoadout = {SPELL_FLAMES, SHOUT_FORCE};

static SaveInfo gSaves[MAX_SAVES];
static int gSaveCount;
static uint32_t gSaveSerial;   // the next save's serial

static void saves_dir(char *out, size_t n, const char *sd) { snprintf(out, n, "%s/wiiu/mudcrab/saves", sd); }
static void legacy_path(char *out, size_t n, const char *sd) { snprintf(out, n, "%s/wiiu/mudcrab/save.txt", sd); }

static int area_by_prefix(const char *prefix)
{
   for (int a = 0; a < gAreaCount; a++)
      if (strcmp(gAreas[a].prefix, prefix) == 0) return a;
   return -1;
}

// Reads a save. Quest state comes back as text for quests_restore.
static int load_save(const char *path, SaveGame *g)
{
   char line[256];
   FILE *f = fopen(path, "r");
   if (!f) return 0;
   memset(g, 0, sizeof(*g));
   g->area = -1;
   g->hours = 9.0f;
   g->health = 100.0f;
   inv_clear(&g->inv);
   int ok = 0, inQuests = 0;
   size_t questLen = 0;
   if (fgets(line, sizeof(line), f) && (strncmp(line, "mudcrab-save 2", 14) == 0 || strncmp(line, "mudcrab-save 3", 14) == 0)) {
      while (fgets(line, sizeof(line), f)) {
         if (inQuests) {
            if (strncmp(line, "quests-end", 10) == 0) {
               inQuests = 0;
               continue;
            }
            size_t len = strlen(line);
            if (questLen + len + 1 < sizeof(g->quests)) {
               memcpy(g->quests + questLen, line, len + 1);
               questLen += len;
            }
            continue;
         }
         char word[16] = {0}, rest[200] = {0};
         if (sscanf(line, "%15s %199[^\n]", word, rest) < 1) continue;
         if (strcmp(word, "quests-begin") == 0) {
            inQuests = 1;
            g->hasQuests = 1;
         } else if (strcmp(word, "area") == 0) {
            g->area = area_by_prefix(strcmp(rest, "-") == 0 ? "" : rest);
         } else if (strcmp(word, "pos") == 0) {
            ok = sscanf(rest, "%f %f %f %f", &g->feet[0], &g->feet[1], &g->feet[2], &g->yaw) == 4;
         } else if (strcmp(word, "hours") == 0) {
            g->hours = (float)atof(rest);
         } else if (strcmp(word, "health") == 0) {
            g->health = (float)atof(rest);
         } else if (strcmp(word, "day") == 0) {
            g->day = atoi(rest);
         } else if (strcmp(word, "visited") == 0) {
            g->visited[0] |= (uint32_t)strtoul(rest, NULL, 16); // the first areas, as older saves kept them
         } else if (strcmp(word, "seen") == 0) {
            // Areas by prefix ("-" the one with none), so a pack run again keeps them.
            for (char *t = strtok(rest, " "); t; t = strtok(NULL, " ")) {
               int a = area_by_prefix(strcmp(t, "-") == 0 ? "" : t);
               if (a >= 0) g->visited[a >> 5] |= 1u << (a & 31);
            }
         } else if (strcmp(word, "found") == 0) {
            char *p = rest;
            for (;;) {
               char *end;
               unsigned long v = strtoul(p, &end, 16);
               if (end == p) break;
               for (int i = 0; i < gPoiCount; i++)
                  if (gPois[i].key == (uint32_t)v) g->found[i >> 5] |= 1u << (i & 31);
               p = end;
            }
         } else if (strcmp(word, "taken") == 0) {
            char *p = rest;
            while (*p && g->takenCount < LOOT_TAKEN_MAX) {
               char *end;
               unsigned long v = strtoul(p, &end, 16);
               if (end == p) break;
               g->taken[g->takenCount++] = (uint32_t)v;
               p = end;
            }
         } else if (strcmp(word, "magic") == 0) {
            g->hasMagic = sscanf(rest, "%d %d", &g->leftSpell, &g->shout) == 2;
         } else if (strcmp(word, "played") == 0) {
            g->played = (float)atof(rest);
         } else if (strcmp(word, "gold") == 0) {
            g->inv.gold = (uint32_t)strtoul(rest, NULL, 10);
            g->hasInventory = 1;
         } else if (strcmp(word, "item") == 0) {
            unsigned form = 0, count = 0;
            int equipped = 0;
            if (sscanf(rest, "%x %u %d", &form, &count, &equipped) >= 2) {
               int item = item_by_form(form);
               if (item >= 0) {
                  inv_add(&g->inv, item, count);
                  if (equipped) {
                     for (int e = 0; e < g->inv.count; e++)
                        if (g->inv.entries[e].item == item && !g->inv.entries[e].equipped) inv_toggle_equip(&g->inv, e);
                  }
               }
               g->hasInventory = 1;
            }
         }
      }
   } else {
      // A save from before areas.txt: "area x y z yaw hours health", areas 0..2 being the
      // world, Whiterun and Dragonsreach.
      static const char *old[3] = {"", "whiterun_", "dragonsreach_"};
      int area = -1;
      ok = sscanf(line, "%d %f %f %f %f %f %f", &area, &g->feet[0], &g->feet[1], &g->feet[2], &g->yaw, &g->hours, &g->health) == 7;
      if (ok && area >= 0 && area < 3) g->area = area_by_prefix(old[area]);
   }
   fclose(f);
   return ok && g->area >= 0 && isfinite(g->feet[0]) && isfinite(g->feet[1]) && isfinite(g->feet[2]);
}

// Just the header of a save, for the lists.
static int read_save_info(const char *path, SaveInfo *s)
{
   FILE *f = fopen(path, "r");
   if (!f) return 0;
   memset(s, 0, sizeof(*s));
   snprintf(s->path, sizeof(s->path), "%s", path);
   char line[256];
   int ok = 0;
   if (fgets(line, sizeof(line), f)) {
      if (strncmp(line, "mudcrab-save 3", 14) == 0) {
         ok = 1;
         for (int n = 0; n < 16 && fgets(line, sizeof(line), f); n++) {
            char word[16] = {0}, rest[200] = {0};
            if (sscanf(line, "%15s %199[^\n]", word, rest) < 1) continue;
            if (!strcmp(word, "serial")) s->serial = (uint32_t)strtoul(rest, NULL, 10);
            else if (!strcmp(word, "name")) snprintf(s->name, sizeof(s->name), "%s", rest);
            else if (!strcmp(word, "where")) snprintf(s->where, sizeof(s->where), "%s", rest);
            else if (!strcmp(word, "doing")) snprintf(s->quest, sizeof(s->quest), "%s", rest);
            else if (!strcmp(word, "played")) s->played = (float)atof(rest);
            else if (!strcmp(word, "kind")) s->kind = !strcmp(rest, "quick") ? SAVE_QUICK : !strcmp(rest, "auto") ? SAVE_AUTO : SAVE_MANUAL;
            else if (!strcmp(word, "area")) break; // the header is over
         }
      } else {
         // save.txt from an earlier version.
         ok = 1;
         snprintf(s->name, sizeof(s->name), "Earlier save");
         SaveGame *g = malloc(sizeof(SaveGame));
         if (g) {
            fclose(f);
            f = NULL;
            if (load_save(path, g) && g->area < gAreaCount) snprintf(s->where, sizeof(s->where), "%s", gAreas[g->area].name);
            else ok = 0;
            free(g);
         }
      }
   }
   if (f) fclose(f);
   return ok;
}

// Finds every save, newest first.
static void scan_saves(const char *sd)
{
   gSaveCount = 0;
   char dir[192], path[192];
   saves_dir(dir, sizeof(dir), sd);
   DIR *d = opendir(dir);
   if (d) {
      struct dirent *e;
      while ((e = readdir(d)) && gSaveCount < MAX_SAVES) {
         size_t len = strlen(e->d_name);
         if (len < 5 || len > 40 || strcmp(e->d_name + len - 4, ".txt") != 0) continue;
         snprintf(path, sizeof(path), "%s/%s", dir, e->d_name);
         if (read_save_info(path, &gSaves[gSaveCount])) gSaveCount++;
      }
      closedir(d);
   }
   legacy_path(path, sizeof(path), sd);
   if (gSaveCount < MAX_SAVES && read_save_info(path, &gSaves[gSaveCount])) gSaves[gSaveCount++].serial = 0;
   // Newest first.
   for (int i = 1; i < gSaveCount; i++) {
      SaveInfo t = gSaves[i];
      int k = i;
      while (k > 0 && gSaves[k - 1].serial < t.serial) {
         gSaves[k] = gSaves[k - 1];
         k--;
      }
      gSaves[k] = t;
   }
   gSaveSerial = 1;
   for (int i = 0; i < gSaveCount; i++)
      if (gSaves[i].serial >= gSaveSerial) gSaveSerial = gSaves[i].serial + 1;
}

static int save_exists(const char *sd)
{
   scan_saves(sd);
   return gSaveCount > 0;
}

// The save is written by a thread of its own on core 0, below the game's priority: writing
// to the SD card can take a while, and the game should not stop for it.
#define SAVE_BYTES (INV_MAX * 32 + SAVE_QUEST_BYTES + LOOT_TAKEN_MAX * 10 + MAX_AREAS * 24 + MAX_POIS * 10 + 1024)
static struct {
   OSThread *thread;
   uint8_t *stack;
   OSEvent wake;
   OSMutex lock;
   char text[SAVE_BYTES], path[192];
   int length, pending;
} gSaver;

static void save_to_card(const char *path, const char *text, int length)
{
   // Written beside the old one and swapped in, so a save cut short never loses the last.
   char temp[200];
   snprintf(temp, sizeof(temp), "%s.new", path);
   FILE *f = fopen(temp, "w");
   if (!f) return;
   size_t wrote = fwrite(text, 1, (size_t)length, f);
   fclose(f);
   if (wrote != (size_t)length) {
      remove(temp);
      return;
   }
   remove(path);
   rename(temp, path);
}

static int saver_main(int argc, const char **argv)
{
   (void)argc;
   (void)argv;
   static char text[SAVE_BYTES], path[192];
   for (;;) {
      OSWaitEvent(&gSaver.wake);
      OSLockMutex(&gSaver.lock);
      int length = gSaver.length, pending = gSaver.pending;
      memcpy(text, gSaver.text, (size_t)length);
      memcpy(path, gSaver.path, sizeof(path));
      gSaver.pending = 0;
      OSUnlockMutex(&gSaver.lock);
      if (pending < 0) break;
      if (pending) save_to_card(path, text, length);
   }
   return 0;
}

static void saver_start(void)
{
   if (gSaver.thread) return;
   OSInitEvent(&gSaver.wake, FALSE, OS_EVENT_MODE_AUTO);
   OSInitMutex(&gSaver.lock);
   gSaver.thread = MEMAllocFromDefaultHeapEx(sizeof(OSThread), 8);
   gSaver.stack = MEMAllocFromDefaultHeapEx(32 * 1024, 16);
   if (!gSaver.thread || !gSaver.stack ||
       !OSCreateThread(gSaver.thread, saver_main, 0, NULL, gSaver.stack + 32 * 1024, 32 * 1024, 26, OS_THREAD_ATTRIB_AFFINITY_CPU0)) {
      if (gSaver.thread) MEMFreeToDefaultHeap(gSaver.thread);
      if (gSaver.stack) MEMFreeToDefaultHeap(gSaver.stack);
      gSaver.thread = NULL;
      gSaver.stack = NULL;
      return;
   }
   OSSetThreadName(gSaver.thread, "Mudcrab saves (core 0)");
   OSResumeThread(gSaver.thread);
}

// Waits for a save still being written (before listing or loading saves).
static void saver_flush(void)
{
   if (!gSaver.thread) return;
   OSLockMutex(&gSaver.lock);
   if (gSaver.pending > 0) {
      save_to_card(gSaver.path, gSaver.text, gSaver.length);
      gSaver.pending = 0;
   }
   OSUnlockMutex(&gSaver.lock);
}

static void saver_stop(void)
{
   if (!gSaver.thread) return;
   OSLockMutex(&gSaver.lock);
   int pending = gSaver.pending;
   gSaver.pending = -1;
   OSUnlockMutex(&gSaver.lock);
   if (pending > 0) save_to_card(gSaver.path, gSaver.text, gSaver.length); // the last save, now
   OSSignalEvent(&gSaver.wake);
   int result;
   OSJoinThread(gSaver.thread, &result);
   MEMFreeToDefaultHeap(gSaver.thread);
   MEMFreeToDefaultHeap(gSaver.stack);
   gSaver.thread = NULL;
   gSaver.stack = NULL;
}

typedef struct {
   int area;
   const float *feet;
   float yaw, hours, health, played;
   const Inventory *inv;
} SaveState;


// Skyrim's calendar: "Morndas, 17th of Last Seed, 4E 201".
static void skyrim_date(int day, char *out, size_t n)
{
   static const char *weekdays[7] = {"Sundas", "Morndas", "Tirdas", "Middas", "Turdas", "Fredas", "Loredas"};
   static const char *months[12] = {"Morning Star", "Sun's Dawn", "First Seed", "Rain's Hand", "Second Seed", "Midyear",
                                    "Sun's Height", "Last Seed", "Hearthfire", "Frostfall", "Sun's Dusk", "Evening Star"};
   static const int lengths[12] = {31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31};
   int month = 7, date = 17 + day, year = 201;
   while (date > lengths[month]) {
      date -= lengths[month];
      if (++month == 12) {
         month = 0;
         year++;
      }
   }
   const char *th = (date % 10 == 1 && date != 11) ? "st" : (date % 10 == 2 && date != 12) ? "nd" : (date % 10 == 3 && date != 13) ? "rd" : "th";
   snprintf(out, n, "%s, %d%s of %s, 4E %d", weekdays[(1 + day) % 7], date, th, months[month], year);
}

// What the player is doing, for the save lists: the newest objective of a running quest.
static void current_objective(char *out, size_t n)
{
   out[0] = 0;
   for (int i = 0; i < quests_count(); i++) {
      const Quest *qu = quests_get(i);
      if (qu->state != 1) continue;
      for (int k = qu->objectiveCount - 1; k >= 0; k--) {
         const QuestObjective *o = &qu->objectives[k];
         if (o->shown && !o->done) {
            snprintf(out, n, "%s", o->text);
            // <Alias=...> reads as the friend's name in the journal; here, just "your friend".
            char *a = strstr(out, "<Alias=");
            if (a) {
               char *e = strchr(a, '>');
               char rest[96];
               snprintf(rest, sizeof(rest), "%s", e ? e + 1 : "");
               snprintf(a, n - (size_t)(a - out), "your friend%s", rest);
            }
            return;
         }
      }
      snprintf(out, n, "%s", qu->name);
   }
}

// `now`: write before returning (leaving the game), else in the background.
static void write_save_kind(const char *sd, int kind, const SaveState *st, int now)
{
   static char text[SAVE_BYTES];
   char dir[192], path[192], name[32], doing[96];
   saves_dir(dir, sizeof(dir), sd);
   mkdir(dir, 0777);
   uint32_t serial = gSaveSerial++;
   if (kind == SAVE_QUICK) {
      snprintf(path, sizeof(path), "%s/quicksave.txt", dir);
      snprintf(name, sizeof(name), "Quicksave");
   } else if (kind == SAVE_AUTO) {
      static int turn;
      snprintf(path, sizeof(path), "%s/autosave%d.txt", dir, turn + 1);
      turn = (turn + 1) % 3;
      snprintf(name, sizeof(name), "Autosave");
   } else {
      snprintf(path, sizeof(path), "%s/save%04u.txt", dir, (unsigned)serial);
      snprintf(name, sizeof(name), "Save %u", (unsigned)serial);
   }
   current_objective(doing, sizeof(doing));
   const Inventory *inv = st->inv;
   int n = snprintf(text, sizeof(text),
                    "mudcrab-save 3\nserial %u\nkind %s\nname %s\nwhere %s\ndoing %s\nplayed %.0f\n"
                    "area %s\npos %.3f %.3f %.3f %.4f\nhours %.3f\nhealth %.1f\ngold %u\n",
                    (unsigned)serial, kind == SAVE_QUICK ? "quick" : kind == SAVE_AUTO ? "auto" : "manual", name,
                    st->area >= 0 && st->area < gAreaCount ? gAreas[st->area].name : "Skyrim", doing[0] ? doing : "-",
                    st->played, st->area >= 0 && st->area < gAreaCount && gAreas[st->area].prefix[0] ? gAreas[st->area].prefix : "-",
                    st->feet[0], st->feet[1], st->feet[2], st->yaw, st->hours, st->health, (unsigned)inv->gold);
   n += snprintf(text + n, sizeof(text) - (size_t)n, "day %d\nmagic %d %d\n", gDay, gLoadout.leftSpell, gLoadout.shout);
   // The areas visited, by prefix; the places found, by key.
   int col = 0;
   for (int a = 0; a < gAreaCount && n < (int)sizeof(text) - 300; a++) {
      if (!was_visited(a)) continue;
      const char *pf = gAreas[a].prefix[0] ? gAreas[a].prefix : "-";
      if (col == 0) n += snprintf(text + n, sizeof(text) - (size_t)n, "seen");
      n += snprintf(text + n, sizeof(text) - (size_t)n, " %s", pf);
      col += (int)strlen(pf) + 1;
      if (col > 150) {
         n += snprintf(text + n, sizeof(text) - (size_t)n, "\n");
         col = 0;
      }
   }
   if (col) n += snprintf(text + n, sizeof(text) - (size_t)n, "\n");
   col = 0;
   for (int i = 0; i < gPoiCount && n < (int)sizeof(text) - 300; i++) {
      if (!poi_found(i)) continue;
      if (col == 0) n += snprintf(text + n, sizeof(text) - (size_t)n, "found");
      n += snprintf(text + n, sizeof(text) - (size_t)n, " %x", (unsigned)gPois[i].key);
      if (++col == 16) {
         n += snprintf(text + n, sizeof(text) - (size_t)n, "\n");
         col = 0;
      }
   }
   if (col) n += snprintf(text + n, sizeof(text) - (size_t)n, "\n");
   for (uint32_t t = 0; t < gLootTakenCount && n < (int)sizeof(text) - 200; t += 16) {
      n += snprintf(text + n, sizeof(text) - (size_t)n, "taken");
      for (uint32_t k = t; k < t + 16 && k < gLootTakenCount; k++)
         n += snprintf(text + n, sizeof(text) - (size_t)n, " %x", (unsigned)gLootTaken[k]);
      n += snprintf(text + n, sizeof(text) - (size_t)n, "\n");
   }
   for (int e = 0; e < inv->count && n < (int)sizeof(text) - 40; e++)
      n += snprintf(text + n, sizeof(text) - (size_t)n, "item %08x %u %d\n", (unsigned)gItems.items[inv->entries[e].item].form,
                    (unsigned)inv->entries[e].count, inv->entries[e].equipped);
   if (quests_loaded() && n < (int)sizeof(text) - 64) {
      n += snprintf(text + n, sizeof(text) - (size_t)n, "quests-begin\n");
      n += quests_save(text + n, (int)sizeof(text) - n - 16);
      n += snprintf(text + n, sizeof(text) - (size_t)n, "quests-end\n");
   }
   if (n >= (int)sizeof(text)) n = (int)sizeof(text) - 1;
   if (now || !gSaver.thread) {
      if (gSaver.thread) { // nothing older may land after this one
         OSLockMutex(&gSaver.lock);
         gSaver.pending = 0;
         OSUnlockMutex(&gSaver.lock);
      }
      save_to_card(path, text, n);
      return;
   }
   OSLockMutex(&gSaver.lock);
   memcpy(gSaver.text, text, (size_t)n);
   gSaver.length = n;
   memcpy(gSaver.path, path, sizeof(path));
   gSaver.pending = 1;
   OSUnlockMutex(&gSaver.lock);
   OSSignalEvent(&gSaver.wake);
}

static void format_played(float seconds, char *out, size_t n)
{
   int m = (int)(seconds / 60.0f);
   snprintf(out, n, "%d:%02d", m / 60, m % 60);
}

static const char *save_path_of(int i) { return i >= 0 && i < gSaveCount ? gSaves[i].path : ""; }

// One save in a list: its name and place, what the player was doing, and how long they had played.
static void draw_save_row(float x, float y, float w, float h, float s, const SaveInfo *sv, int on)
{
   ui_rect(x, y, w, h - 4 * s, on ? 0x2E2A22F0 : 0x14141ACC);
   if (on) ui_rect(x, y, 3 * s, h - 4 * s, 0xC8BFA4FF);
   char top[128], played[16];
   format_played(sv->played, played, sizeof(played));
   snprintf(top, sizeof(top), "%s  -  %s", sv->name, sv->where[0] ? sv->where : "Skyrim");
   ui_text(x + 14 * s, y + 6 * s, 20 * s, on ? 0xF4EFE2FF : 0xC8C2B6FF, top);
   float pw = ui_text_width(16 * s, played);
   ui_text(x + w - pw - 14 * s, y + 9 * s, 16 * s, 0x8A867CFF, played);
   if (sv->quest[0] && strcmp(sv->quest, "-")) ui_text(x + 14 * s, y + 31 * s, 15 * s, 0x9A958CFF, sv->quest);
}

#define LOAD_ROWS 7
static int gLoadFirst;

static void draw_load_list(UiTarget target, float w, float h, int selected)
{
   float s = h / 720.0f;
   ui_begin(target, w, h);
   centred(w, 50 * s, 40 * s, 0xEDE8DCFF, "Load");
   ui_rect(w * 0.2f, 104 * s, w * 0.6f, 2 * s, 0x5A564EFF);
   for (int r = 0; r < LOAD_ROWS && gLoadFirst + r < gSaveCount; r++) {
      int i = gLoadFirst + r;
      draw_save_row(w * 0.15f, 124 * s + r * 74 * s, w * 0.7f, 74 * s, s, &gSaves[i], i == selected);
   }
   if (gLoadFirst > 0) centred(w, 112 * s, 14 * s, 0x8A867CFF, "...");
   if (gLoadFirst + LOAD_ROWS < gSaveCount) centred(w, 124 * s + LOAD_ROWS * 74 * s, 14 * s, 0x8A867CFF, "more below");
   centred(w, h * 0.94f, 16 * s, 0x6E6A62FF, target == UI_DRC ? "Tap a save, or A to load, B to go back" : "A: load   B: back");
   ui_end();
}

// The list of saves from the title menu: returns the one chosen, -1 for back.
static int run_load_list(const char *sd)
{
   saver_flush();
   scan_saves(sd);
   int selected = 0, stickHeld = 0, underFinger = -1;
   gLoadFirst = 0;
   while (WHBProcIsRunning() && gSaveCount > 0) {
      music_update();
      VPADStatus pad;
      read_pad(&pad);
      int up = pad.trigger & (VPAD_BUTTON_UP | VPAD_STICK_L_EMULATION_UP);
      int down = pad.trigger & (VPAD_BUTTON_DOWN | VPAD_STICK_L_EMULATION_DOWN);
      if (!up && !down) {
         if (pad.leftStick.y > 0.6f && !stickHeld) up = 1;
         if (pad.leftStick.y < -0.6f && !stickHeld) down = 1;
      }
      stickHeld = fabsf(pad.leftStick.y) > 0.4f;
      if (up && selected > 0) selected--;
      if (down && selected < gSaveCount - 1) selected++;
      if (selected < gLoadFirst) gLoadFirst = selected;
      if (selected >= gLoadFirst + LOAD_ROWS) gLoadFirst = selected - LOAD_ROWS + 1;
      if (pad.trigger & VPAD_BUTTON_B) return -1;
      int chosen = (pad.trigger & VPAD_BUTTON_A) != 0;
      VPADTouchData touch;
      VPADGetTPCalibratedPointEx(VPAD_CHAN_0, VPAD_TP_854X480, &touch, &pad.tpNormal);
      float s = 480.0f / 720.0f;
      if (touch.touched && touch.validity == 0) {
         underFinger = -1;
         for (int r = 0; r < LOAD_ROWS && gLoadFirst + r < gSaveCount; r++) {
            float y = 124 * s + r * 74 * s;
            if (touch.x >= 854.0f * 0.15f && touch.x <= 854.0f * 0.85f && touch.y >= y && touch.y < y + 74 * s) underFinger = gLoadFirst + r;
         }
         if (underFinger >= 0) selected = underFinger;
      } else if (!touch.touched && underFinger >= 0) {
         chosen = 1;
         underFinger = -1;
      }
      if (chosen) return selected;
      present_2d(draw_load_list, selected);
   }
   return -1;
}

// ---------------------------------------------------------------------------------------
// The GamePad: a map with zoom, travel between the areas, waiting, the controls, the dialogue
// menu, and a way back to the main menu.

// pad_ui_input's answer when B asks for the Character Menu (not an on-screen button).
#define PRESS_CHARMENU 1000
typedef enum { PAGE_MAP, PAGE_WORLD, PAGE_SYSTEM, PAGE_CONTROLS, PAGE_CONFIRM, PAGE_TALK, PAGE_JOURNAL, PAGE_SAVE, PAGE_LOAD, PAGE_DEV, PAGE_PAUSE } Page;
typedef enum {
   BTN_MAP, BTN_JOURNAL, BTN_ITEMS, BTN_SYSTEM,            // the tabs along the bottom
   BTN_SAVE, BTN_LOAD, BTN_WAIT, BTN_CONTROLS, BTN_MENU, BTN_MIRROR, // the System page's tiles
   BTN_ZOOM_IN, BTN_ZOOM_OUT, BTN_WORLD, BTN_FAST_TRAVEL, BTN_BACK, BTN_YES, BTN_NO,
   BTN_UNMIRROR,                                           // over the game on the GamePad
   BTN_DEV0, BTN_DEV1, BTN_DEV2, BTN_DEV3, BTN_DEV4, BTN_DEV5, BTN_DEV6, BTN_DEV7, // the developer menu
   BTN_NEW_SAVE, BTN_QUICK_SAVE,
   BTN_SLOT0, BTN_SLOT1, BTN_SLOT2, BTN_SLOT3, BTN_SLOT4, BTN_SLOT5,
   BTN_SLOT_UP, BTN_SLOT_DOWN,
   BTN_TAB_QUESTS, BTN_TAB_STATS, BTN_SHOW_ON_MAP,
   BTN_QUEST0, BTN_QUEST1, BTN_QUEST2, BTN_QUEST3, BTN_QUEST4, BTN_QUEST5, BTN_QUEST6, BTN_QUEST7,
   BTN_P0, BTN_P1, BTN_P2, BTN_P3, BTN_P4, BTN_P5, BTN_P6, // the pause menu's rows
   BTN_COUNT
} Button;
// The pause menu (+): on the TV over the game, and on the GamePad to tap.
enum { PAUSE_RESUME, PAUSE_SAVE, PAUSE_LOAD, PAUSE_WAIT, PAUSE_SETTINGS, PAUSE_CONTROLS, PAUSE_QUIT, PAUSE_COUNT };
static const char *kPauseItems[PAUSE_COUNT] = {"Resume", "Save", "Load", "Wait", "Settings", "Controls", "Main Menu"};
static const char *kPauseHelp[PAUSE_COUNT] = {"Back to the game", "A new save of where you are", "Pick up an earlier save",
                                              "Rest for an hour", "Picture, sound, subtitles and the HUD",
                                              "What the buttons do", "Leave for the title screen"};
#define TAB_COUNT 4
// The developer menu (both sticks clicked together): testing shortcuts.
enum { DEV_GOD, DEV_SKIP, DEV_STAGE, DEV_COMPLETE, DEV_GOTO, DEV_GOLD, DEV_DISCOVER, DEV_FLY, DEV_COUNT };
static const char *kDevLabels[DEV_COUNT] = {"God Mode", "Skip Step", "Next Quest Stage", "Complete Quest",
                                            "Go to Objective", "+1000 Gold", "Discover All Places", "Fly Freely"};
static const char *kDevHelp[DEV_COUNT] = {"Can't be hurt; health, magicka, stamina full", "Whatever the quest waits for, done",
                                          "Jump the quest to its next part", "Jump to the quest's ending",
                                          "Put you at the quest marker (in this area)", "For the shops",
                                          "Every place on the map, fast travel anywhere", "No gravity or walls (ZR / ZL: up / down)"};
static int gDevGod;
#define SLOT_BUTTONS 6
#define BTN_OPTION0 100 // dialogue options on the GamePad: BTN_OPTION0 + n

// The GamePad's 854x480 screen: the page above, the tabs along the bottom.
#define MAP_W 854.0f
#define MAP_H 424.0f
#define TAB_Y 424.0f
#define TAB_W (854.0f / TAB_COUNT)
static const float kZoom[] = {45.0f, 80.0f, 140.0f, 240.0f, 400.0f}; // render units, centre to top edge
#define ZOOM_LEVELS (int)(sizeof(kZoom) / sizeof(kZoom[0]))
static const float kWorldZoom[] = {1.0f, 2.2f, 4.5f};               // the world map: fitted, closer, closest
#define WORLD_ZOOMS (int)(sizeof(kWorldZoom) / sizeof(kWorldZoom[0]))
#define TALK_ROW 34.0f

static int gSlotFirst; // the first save shown on the load page
static int gPadMirror; // the game shown on the GamePad (kept from one game to the next)

// The controls, laid out as Skyrim's Nintendo Switch version has them (the GamePad's buttons
// sit where the Switch's do).
static const char *kControls[][2] = {
   {"Left stick", "Move (click: sneak)"},
   {"Right stick", "Look (click: first / third person)"},
   {"A", "Activate: talk, search, open, take"},
   {"B", "Character Menu; back"},
   {"X", "Jump"},
   {"Y", "Ready / sheathe weapon"},
   {"ZR", "Right hand: attack (hold: power attack)"},
   {"ZL", "Left hand: cast its spell, or block if empty"},
   {"L (hold)", "Sprint"},
   {"R", "Shout (choose it under Magic)"},
   {"D-pad", "Up: next spell; down, left, right: potions"},
   {"+  /  -", "Pause menu  /  Wait"},
};
#define CONTROL_LINES (int)(sizeof(kControls) / sizeof(kControls[0]))

// Skyrim's map marker types, as the world map names them.
static const char *kPlaceKinds[] = {"Location", "City", "Town", "Settlement", "Cave", "Camp", "Fort", "Nordic Ruin",
                                    "Dwemer Ruin", "Shipwreck", "Grove", "Landmark", "Dragon Lair", "Farm", "Wood Mill",
                                    "Mine", "Imperial Camp", "Stormcloak Camp", "Standing Stone", "Wheat Mill", "Smelter",
                                    "Stable", "Imperial Tower", "Clearing", "Pass", "Altar", "Rock", "Lighthouse",
                                    "Orc Stronghold", "Giant Camp", "Shack", "Nordic Tower", "Nordic Dwelling", "Docks",
                                    "Shrine", "Palace", "City", "Palace", "City", "Palace", "City", "Palace", "City",
                                    "Palace", "City", "Palace", "City", "Palace", "City", "Palace", "City", "Palace", "City"};
// The nine hold capitals (Skyrim's "capitol" markers, 36 to 52 even) and plain city markers.
static int place_is_city(int k) { return k == 1 || (k >= 36 && k <= 52 && k % 2 == 0); }
// The nine hold capitals alone: Riften, Windhelm, Whiterun, Solitude, Markarth, Winterhold,
// Morthal, Falkreath and Dawnstar, the places a new game's map shows before any are found.
static int place_is_capital(int k) { return k >= 36 && k <= 52 && k % 2 == 0; }
static const char *place_kind(int k) { return k > 0 && k < (int)(sizeof(kPlaceKinds) / sizeof(kPlaceKinds[0])) ? kPlaceKinds[k] : kPlaceKinds[0]; }

// The world map picture (worldmap.bin from wiiu-pack): all of Tamriel's landscape from above.
static GX2Texture gWorldMap;
static int gWorldMapReady, gWorldMapWorld, gWorldMapTried;
static float gWorldMapRect[4]; // render space: left x, top z, width, height

static void worldmap_load(const char *sd)
{
   char path[256];
   snprintf(path, sizeof(path), "%s/wiiu/mudcrab/worldmap.bin", sd);
   uint32_t size = 0;
   uint8_t *d = read_file_progress(path, &size, NULL, 0, 0, NULL);
   if (!d) return;
   if (size > 32 && memcmp(d, "MCWM", 4) == 0 && be32(d + 4) == 1) {
      uint32_t w = be32(d + 8), h = be32(d + 12), mips = be32(d + 16), bytes = 0;
      float upp = bef(d + 28);
      for (uint32_t l = 0; l < mips; l++) bytes += bc_level_bytes(w, h, l, 8);
      if (w && h && upp > 0.0f && 32 + bytes <= size &&
          !upload_bc_texture(&gWorldMap, GX2_SURFACE_DIM_TEXTURE_2D, GX2_SURFACE_FORMAT_UNORM_BC1, w, h, 1, mips, d + 32)) {
         gWorldMapRect[0] = bef(d + 20);
         gWorldMapRect[1] = bef(d + 24);
         gWorldMapRect[2] = (float)w * upp;
         gWorldMapRect[3] = (float)h * upp;
         gWorldMapReady = 1;
      }
   }
   free(d);
   // The picture is of the world the first area is in (Tamriel).
   gWorldMapWorld = gAreaCount > 0 ? gAreas[0].world : 0;
}

// Whether the player may fast travel to place `i`: found already, or one of the major cities
// (known from the start, as Skyrim shows them on its map).
static int poi_can_travel(int i) { return i >= 0 && i < gPoiCount && (poi_found(i) || place_is_capital(gPois[i].kind)); }
// Shown on the maps: the places found, and the cities and towns (known from the start).
static int poi_shown(int i) { return poi_can_travel(i); }
// Whether place `i` belongs on the map of `world`. The walled cities (Whiterun, Solitude,
// Markarth, Riften, Windhelm) are worlds of their own in Skyrim, but share Tamriel's ground and
// its coordinates, so their places go on Tamriel's maps too.
static int poi_in_world(int i, int world)
{
   if (gPois[i].area < 0 || gPois[i].area >= gAreaCount) return 0;
   const AreaInfo *a = &gAreas[gPois[i].area];
   if (a->world == world) return 1;
   return world == gWorldMapWorld && !strcmp(a->kind, "city");
}
static int poi_on_world_map(int i) { return gWorldMapReady && poi_in_world(i, gWorldMapWorld); }

// The journal's list: running quests, then finished ones. Returns how many (into `out`).
static int journal_list(int *out, int max)
{
   int n = 0;
   for (int pass = 1; pass <= 2; pass++)
      for (int i = 0; i < quests_count() && n < max; i++)
         if (quests_get(i)->state == pass) out[n++] = i;
   return n;
}

// Where a running quest points next (its newest open objective with a place): 0 if nowhere.
static int journal_target(int quest, float out[3])
{
   const Quest *qu = quests_get(quest);
   if (!qu || qu->state != 1) return 0;
   for (int k = qu->objectiveCount - 1; k >= 0; k--) {
      const QuestObjective *o = &qu->objectives[k];
      if (o->shown && !o->done && o->hasTarget) {
         memcpy(out, o->target, 12);
         return 1;
      }
   }
   return 0;
}

typedef struct {
   Page page, back;  // back: the page to return to after a conversation
   int zoom;         // the local map's zoom
   int pressed;      // button under the finger, -1 for none
   int confirmYes;   // highlighted choice on the confirm page
   int stickHeld;
   int mapPressed;   // a finger on the map itself
   float mapTouch[2];
   int mapTapped;    // lifted off the local map this frame (at mapTouch)
   int confirmLoad;  // the confirm page asks about loading this save (-1: the main menu)
   int journalTab;   // 0 quests, 1 stats
   int journalSel;   // the quest shown (index in the journal's list)
   int mapWorld;     // the Map tab opens the world map (else the area's own)
   int wmZoom;       // the world map's zoom
   float wmCentre[2]; // render x, z in the middle of the world map
   int wmSel;        // the place picked on the world map, -1 for none
   int mirror;       // the game itself on the GamePad (the pages a tap away)
   int touching;     // a finger is on the screen
   int dragging;     // the finger has moved: panning the world map, not tapping
   float touchStart[2], touchLast[2];
   int pauseSel;     // the pause menu's highlighted row
   int pauseView;    // 0 the list, 1 the controls
   Page pauseFrom;   // the GamePad page to go back to
} PadUi;

static float wm_scale(const PadUi *ui)
{
   float fit = fminf(MAP_W / gWorldMapRect[2], MAP_H / gWorldMapRect[3]) * 0.97f;
   return fit * kWorldZoom[ui->wmZoom];
}

static void wm_to_screen(const PadUi *ui, float x, float z, float *sx, float *sy)
{
   float s = wm_scale(ui);
   *sx = MAP_W * 0.5f + (x - ui->wmCentre[0]) * s;
   *sy = MAP_H * 0.5f + (z - ui->wmCentre[1]) * s;
}

// Keeps the world map's middle over the picture.
static void wm_clamp(PadUi *ui)
{
   const float *r = gWorldMapRect;
   ui->wmCentre[0] = fmaxf(r[0], fminf(r[0] + r[2], ui->wmCentre[0]));
   ui->wmCentre[1] = fmaxf(r[1], fminf(r[1] + r[3], ui->wmCentre[1]));
   if (ui->wmZoom == 0) { // all of it fits: centred
      ui->wmCentre[0] = r[0] + r[2] * 0.5f;
      ui->wmCentre[1] = r[1] + r[3] * 0.5f;
   }
}

// Opens the world map around `at` (when the player is somewhere on it), else all of it.
static void wm_open(PadUi *ui, const float at[3], int onIt)
{
   ui->page = PAGE_WORLD;
   ui->mapWorld = 1;
   ui->wmZoom = onIt ? 1 : 0;
   if (onIt) {
      ui->wmCentre[0] = at[0];
      ui->wmCentre[1] = at[2];
   }
   wm_clamp(ui);
}

// The place nearest a tap on the world map (within reach of a finger), or -1.
static int wm_pick(const PadUi *ui, float tx, float ty)
{
   int best = -1;
   float bestD = 30.0f * 30.0f;
   for (int i = 0; i < gPoiCount; i++) {
      if (!poi_on_world_map(i)) continue;
      if (!poi_shown(i)) continue; // not on the map until found
      float sx, sy;
      wm_to_screen(ui, gPois[i].pos[0], gPois[i].pos[2], &sx, &sy);
      float d = (sx - tx) * (sx - tx) + (sy - ty) * (sy - ty);
      if (d < bestD) {
         bestD = d;
         best = i;
      }
   }
   return best;
}

// Where button `b` sits on the GamePad on `page`; 0 if it is not shown there.
static int button_rect(Button b, const PadUi *ui, float *x, float *y, float *w, float *h)
{
   Page page = ui->page;
   if (b < TAB_COUNT) {
      *x = b * TAB_W; *y = TAB_Y; *w = TAB_W; *h = 480.0f - TAB_Y;
      return page != PAGE_TALK;
   }
   if (b >= BTN_DEV0 && b <= BTN_DEV7) {
      int i = b - BTN_DEV0;
      *w = 196; *h = 150;
      *x = 18 + (i % 4) * (196 + 10); *y = 58 + (i / 4) * (150 + 12);
      return page == PAGE_DEV;
   }
   if (b == BTN_UNMIRROR) {
      *x = 854 - 112; *y = 8; *w = 104; *h = 36;
      return ui->mirror && page != PAGE_TALK && page != PAGE_CONFIRM && page != PAGE_DEV && page != PAGE_PAUSE;
   }
   if (b >= BTN_P0 && b <= BTN_P6) {
      *x = 40; *y = 70 + (b - BTN_P0) * 50; *w = 330; *h = 44;
      return page == PAGE_PAUSE && ui->pauseView == 0;
   }
   if (ui->mirror && page != PAGE_TALK && page != PAGE_CONFIRM && page != PAGE_DEV && page != PAGE_PAUSE) return 0; // the game fills the screen
   if (b >= BTN_SAVE && b <= BTN_MIRROR) {
      int i = b - BTN_SAVE;
      *w = 254; *h = 150;
      *x = 35 + (i % 3) * (254 + 16); *y = 52 + (i / 3) * (150 + 16);
      return page == PAGE_SYSTEM;
   }
   switch (b) {
   case BTN_ZOOM_IN: case BTN_ZOOM_OUT:
      *x = MAP_W - 66; *y = b == BTN_ZOOM_IN ? 150 : 210; *w = 52; *h = 52;
      return page == PAGE_MAP || page == PAGE_WORLD;
   case BTN_WORLD:
      *x = MAP_W - 126; *y = 12; *w = 112; *h = 38;
      return (page == PAGE_MAP && gWorldMapReady) || page == PAGE_WORLD;
   case BTN_FAST_TRAVEL:
      *x = 296; *y = MAP_H - 66; *w = 140; *h = 48;
      return page == PAGE_WORLD && poi_can_travel(ui->wmSel);
   case BTN_BACK:
      *x = MAP_W - 130; *y = 12; *w = 114; *h = 38;
      return page == PAGE_SAVE || page == PAGE_LOAD || page == PAGE_CONTROLS || (page == PAGE_PAUSE && ui->pauseView == 1);
   case BTN_YES: case BTN_NO:
      *x = MAP_W * 0.5f + (b == BTN_YES ? -170 : 20); *y = 280; *w = 150; *h = 56;
      return page == PAGE_CONFIRM;
   case BTN_NEW_SAVE: case BTN_QUICK_SAVE:
      *x = b == BTN_NEW_SAVE ? 32 : MAP_W * 0.5f + 8; *y = 76; *w = MAP_W * 0.5f - 40; *h = 54;
      return page == PAGE_SAVE;
   case BTN_SLOT_UP: case BTN_SLOT_DOWN:
      *x = MAP_W - 66; *y = b == BTN_SLOT_UP ? 70 : 354; *w = 50; *h = 50;
      return page == PAGE_LOAD;
   case BTN_TAB_QUESTS: case BTN_TAB_STATS:
      *x = b == BTN_TAB_QUESTS ? 16 : 150; *y = 10; *w = 126; *h = 34;
      return page == PAGE_JOURNAL;
   case BTN_SHOW_ON_MAP:
      *x = MAP_W - 186; *y = 10; *w = 170; *h = 34;
      return page == PAGE_JOURNAL && ui->journalTab == 0;
   default:
      if (b >= BTN_QUEST0 && b <= BTN_QUEST7) {
         int list[16];
         *x = 10; *y = 56 + (b - BTN_QUEST0) * 45; *w = 220; *h = 43;
         return page == PAGE_JOURNAL && ui->journalTab == 0 && (int)(b - BTN_QUEST0) < journal_list(list, 16);
      }
      if (b >= BTN_SLOT0 && b < BTN_SLOT0 + SLOT_BUTTONS) {
         *x = 16; *y = 64 + (b - BTN_SLOT0) * 58; *w = MAP_W - 100; *h = 54;
         return page == PAGE_LOAD && gSlotFirst + (int)(b - BTN_SLOT0) < gSaveCount;
      }
      return 0;
   }
}

static const char *button_label(Button b, const PadUi *ui)
{
   static const char *labels[] = {"Map", "Journal", "Items", "System", "Save", "Load", "Wait", "Controls", "Main Menu",
                                  "Play on GamePad", "+", "-", "World", "Fast Travel", "Back", "Yes", "No", "Menu"};
   if (b == BTN_WORLD) return ui->page == PAGE_WORLD ? "Local" : "World";
   if (b == BTN_NEW_SAVE) return "New Save";
   if (b == BTN_QUICK_SAVE) return "Quicksave";
   if (b == BTN_SLOT_UP) return "^";
   if (b == BTN_SLOT_DOWN) return "v";
   if (b == BTN_TAB_QUESTS) return "Quests";
   if (b == BTN_TAB_STATS) return "General Stats";
   if (b == BTN_SHOW_ON_MAP) return "Show on Map";
   if (b >= BTN_P0 && b <= BTN_P6) return kPauseItems[b - BTN_P0];
   if (b > BTN_UNMIRROR) return "";
   return labels[b];
}

static int button_at(const PadUi *ui, float tx, float ty, int talkOptions)
{
   if (ui->page == PAGE_TALK) {
      for (int i = 0; i < talkOptions; i++) {
         float y = 60 + i * TALK_ROW;
         if (tx >= 16 && tx <= 838 && ty >= y && ty < y + TALK_ROW) return BTN_OPTION0 + i;
      }
      return -1;
   }
   for (int b = 0; b < BTN_COUNT; b++) {
      float x, y, w, h;
      if (button_rect((Button)b, ui, &x, &y, &w, &h) && tx >= x && tx <= x + w && ty >= y && ty <= y + h) return b;
   }
   return -1;
}

static void frame_rect(float x, float y, float w, float h, uint32_t edge)
{
   ui_rect(x, y, w, 2, edge);
   ui_rect(x, y + h - 2, w, 2, edge);
   ui_rect(x, y, 2, h, edge);
   ui_rect(x + w - 2, y, 2, h, edge);
}

// The text size (no bigger than `size`) at which `text` fits in `maxW`: labels shrink rather
// than spill over into the next button.
static float fit_size(float size, const char *text, float maxW)
{
   float w = ui_text_width(size, text);
   if (w > maxW && w > 0.0f) size *= maxW / w;
   return size < 10.0f ? 10.0f : size;
}

static float ui_wrapped(float x, float y, float width, float size, float lineHeight, uint32_t rgba, const char *text, float bottom);

static void draw_button(Button b, const PadUi *ui, int active)
{
   float x, y, w, h;
   if (!button_rect(b, ui, &x, &y, &w, &h)) return;
   int pressed = ui->pressed == (int)b;
   ui_rect(x, y, w, h, pressed ? 0x4A4336F0 : active ? 0x2E2A22F0 : 0x14141AD8);
   frame_rect(x, y, w, h, active ? 0xC8BFA4FF : 0x5A564EFF);
   float size = (b == BTN_ZOOM_IN || b == BTN_ZOOM_OUT || b == BTN_SLOT_UP || b == BTN_SLOT_DOWN) ? 26 : 18;
   const char *label = button_label(b, ui);
   size = fit_size(fminf(size, h - 10.0f), label, w - 16.0f);
   ui_text(x + (w - ui_text_width(size, label)) * 0.5f, y + (h - size) * 0.5f, size, active ? 0xF4EFE2FF : 0xBDB8ACFF, label);
}

// Handles GamePad buttons and touch. Returns the button activated this frame, or -1.
static int pad_ui_input(PadUi *ui, const VPADStatus *pad, VPADTouchData *touch, int talkOptions)
{
   int activated = -1;
   ui->mapTapped = 0;
   if (touch->touched && touch->validity == 0) {
      float tx = touch->x, ty = touch->y;
      if (!ui->touching) { // a new touch
         ui->touching = 1;
         ui->pressed = button_at(ui, tx, ty, talkOptions);
         ui->mapPressed = ui->pressed < 0 && !ui->mirror && (ui->page == PAGE_MAP || ui->page == PAGE_WORLD) && ty < MAP_H;
         ui->dragging = 0;
         ui->touchStart[0] = ui->touchLast[0] = tx;
         ui->touchStart[1] = ui->touchLast[1] = ty;
      } else if (ui->pressed >= 0) {
         ui->pressed = button_at(ui, tx, ty, talkOptions); // slid off: lifting there does nothing
         if (ui->pressed < 0) ui->pressed = -2;
      }
      if (ui->mapPressed && ui->page == PAGE_WORLD) {
         if (hypotf(tx - ui->touchStart[0], ty - ui->touchStart[1]) > 8.0f) ui->dragging = 1;
         if (ui->dragging) { // panning
            float s = wm_scale(ui);
            ui->wmCentre[0] -= (tx - ui->touchLast[0]) / s;
            ui->wmCentre[1] -= (ty - ui->touchLast[1]) / s;
            wm_clamp(ui);
         }
      }
      ui->touchLast[0] = ui->mapTouch[0] = tx;
      ui->touchLast[1] = ui->mapTouch[1] = ty;
   } else if (!touch->touched) {
      if (ui->pressed >= 0) activated = ui->pressed; // lifted off over a button
      else if (ui->mapPressed && !ui->dragging) {
         if (ui->page == PAGE_WORLD) ui->wmSel = wm_pick(ui, ui->mapTouch[0], ui->mapTouch[1]);
         else ui->mapTapped = 1;
      }
      ui->pressed = -1;
      ui->mapPressed = 0;
      ui->dragging = 0;
      ui->touching = 0;
   }
   if (ui->page == PAGE_TALK) return activated; // the conversation handles the buttons
   if (ui->page == PAGE_PAUSE) {
      // Up and down the list, A to pick, B or + to go back to the game.
      int up = pad->trigger & (VPAD_BUTTON_UP | VPAD_STICK_L_EMULATION_UP);
      int down = pad->trigger & (VPAD_BUTTON_DOWN | VPAD_STICK_L_EMULATION_DOWN);
      if (!up && !down && !ui->stickHeld) {
         up = pad->leftStick.y > 0.6f;
         down = pad->leftStick.y < -0.6f;
      }
      ui->stickHeld = fabsf(pad->leftStick.y) > 0.4f;
      if (ui->pauseView == 1) {
         if (pad->trigger & (VPAD_BUTTON_B | VPAD_BUTTON_A | VPAD_BUTTON_PLUS)) activated = BTN_BACK;
         return activated;
      }
      if (up) {
         ui->pauseSel = (ui->pauseSel + PAUSE_COUNT - 1) % PAUSE_COUNT;
         sfx_play("ui_move", NULL, 0.5f);
      }
      if (down) {
         ui->pauseSel = (ui->pauseSel + 1) % PAUSE_COUNT;
         sfx_play("ui_move", NULL, 0.5f);
      }
      if (activated >= BTN_P0 && activated <= BTN_P6) ui->pauseSel = activated - BTN_P0;
      if (pad->trigger & VPAD_BUTTON_A) activated = BTN_P0 + ui->pauseSel;
      if (pad->trigger & (VPAD_BUTTON_B | VPAD_BUTTON_PLUS)) activated = BTN_P0 + PAUSE_RESUME;
      return activated;
   }
   if ((pad->trigger & VPAD_BUTTON_PLUS) && ui->page != PAGE_CONFIRM) {
      // The pause menu, from anywhere on the GamePad.
      ui->pauseFrom = ui->page;
      ui->page = PAGE_PAUSE;
      ui->pauseSel = 0;
      ui->pauseView = 0;
      ui->pressed = -1;
      sfx_play("ui_ok", NULL, 0.6f);
      return -1;
   }
   if (pad->trigger & VPAD_BUTTON_PLUS) activated = BTN_NO;
   if (ui->page != PAGE_CONFIRM) {
      // Skyrim's buttons: - waits; B opens the Character Menu from the game, and backs out of
      // the GamePad's other pages (the world map, the journal, saving, the developer page...)
      // to its map first. L and R are the game's (sprint, shout).
      if (pad->trigger & VPAD_BUTTON_MINUS) activated = BTN_WAIT;
      if (pad->trigger & VPAD_BUTTON_B) {
         if (ui->page == PAGE_LOAD || ui->page == PAGE_SAVE || ui->page == PAGE_CONTROLS) {
            ui->page = PAGE_SYSTEM;
            return -1;
         }
         if (ui->page != PAGE_MAP) {
            ui->page = PAGE_MAP;
            return -1;
         }
         activated = PRESS_CHARMENU;
      }
   } else {
      int left = pad->trigger & (VPAD_BUTTON_LEFT | VPAD_STICK_L_EMULATION_LEFT);
      int right = pad->trigger & (VPAD_BUTTON_RIGHT | VPAD_STICK_L_EMULATION_RIGHT);
      if (!left && !right && !ui->stickHeld) {
         left = pad->leftStick.x < -0.6f;
         right = pad->leftStick.x > 0.6f;
      }
      ui->stickHeld = fabsf(pad->leftStick.x) > 0.4f;
      if (left) ui->confirmYes = 1;
      if (right) ui->confirmYes = 0;
      if (pad->trigger & VPAD_BUTTON_A) activated = ui->confirmYes ? BTN_YES : BTN_NO;
      if (pad->trigger & VPAD_BUTTON_B) activated = BTN_NO;
   }
   return activated;
}

static void map_to_screen(float halfW, float halfH, const float cam[3], const float p[3], float *sx, float *sy)
{
   *sx = MAP_W * 0.5f + (p[0] - cam[0]) / halfW * MAP_W * 0.5f;
   *sy = MAP_H * 0.5f + (p[2] - cam[2]) / halfH * MAP_H * 0.5f; // north (-z) is up
}

static MapTarget gMap;

typedef struct {
   float fps, cpuMs;
   float worstMs, worstAge;   // the slowest frame of the last few seconds, and what it did
   const char *worstWhy;
} FrameStats;

typedef struct {
   int set;
   float pos[3];
} Marker;

// What the journal's stats page shows (set each frame by the world loop).
static float gJournalHours, gJournalPlayed;
static uint32_t gJournalGold;

// Text broken into lines at `width`: returns the y below it (stops at `bottom`).
static float ui_wrapped(float x, float y, float width, float size, float lineHeight, uint32_t rgba, const char *text, float bottom)
{
   char line[256];
   const char *p = text;
   while (*p && y < bottom) {
      int len = 0, lastSpace = -1;
      while (p[len] && len < 255) {
         memcpy(line, p, (size_t)len + 1);
         line[len + 1] = 0;
         if (ui_text_width(size, line) > width) break;
         if (p[len] == ' ') lastSpace = len;
         len++;
      }
      int take = p[len] && lastSpace > 0 ? lastSpace : len;
      if (take <= 0) take = 1;
      memcpy(line, p, (size_t)take);
      line[take] = 0;
      ui_text(x, y, size, rgba, line);
      y += lineHeight;
      p += take;
      while (*p == ' ') p++;
   }
   return y;
}

// A dark rounded-looking label behind text drawn over the map.
static void pill(float x, float y, float size, uint32_t rgba, const char *text)
{
   float w = ui_text_width(size, text);
   ui_rect(x, y, w + 24, size + 18, 0x0C0C10C8);
   ui_rect(x, y + size + 16, w + 24, 2, 0x5A564E90);
   ui_text(x + 12, y + 9, size, rgba, text);
}

static void clock_text(float hours, char *out, size_t n)
{
   int h = (int)hours;
   snprintf(out, n, "%d:%02d %s", h % 12 ? h % 12 : 12, (int)((hours - h) * 60.0f), h < 12 ? "AM" : "PM");
}

// A place on a map: a diamond-ish square, bigger for cities and towns.
static void place_dot(float sx, float sy, int kind, int known, int selected)
{
   float r = place_is_city(kind) ? 6.0f : kind == 2 ? 5.0f : 3.5f;
   if (selected) {
      ui_rect(sx - r - 5, sy - r - 5, 2 * r + 10, 2 * r + 10, 0xF4EFE2FF);
      ui_rect(sx - r - 3, sy - r - 3, 2 * r + 6, 2 * r + 6, 0x101010FF);
   }
   ui_rect(sx - r - 1.5f, sy - r - 1.5f, 2 * r + 3, 2 * r + 3, 0x101010D0);
   uint32_t c = !known ? 0x8A867CC0 : place_is_city(kind) ? 0xE8C860FF : 0xF4EFE2FF;
   ui_rect(sx - r, sy - r, 2 * r, 2 * r, c);
}

static void you_marker(float sx, float sy, float yaw)
{
   ui_rect(sx - 7, sy - 7, 14, 14, 0x200808FF);
   ui_rect(sx - 5, sy - 5, 10, 10, 0xE04030FF);
   for (int k = 1; k <= 3; k++) ui_rect(sx - 2 + sinf(yaw) * (7 + k * 4), sy - 2 - cosf(yaw) * (7 + k * 4), 4, 4, 0xF0E0C0FF);
}

// The pause menu on the TV: the game dimmed behind a column of choices, in Skyrim's manner
// (capitals, the chosen one bright between two short rules), where you are along the top.
static void draw_pause_tv(const PadUi *ui, const char *where, const char *date, const char *clock)
{
   ui_rect(0, 0, 1280, 720, 0x000000B4);
   ui_rect(390, 0, 500, 720, 0x08080C70);
   ui_rect(390, 0, 1, 720, 0x5A564E60);
   ui_rect(889, 0, 1, 720, 0x5A564E60);
   centred(1280, 70, 20, 0xC8BFA4FF, where);
   char when[96];
   snprintf(when, sizeof(when), "%s   %s", clock, date);
   centred(1280, 100, 16, 0x8A867CFF, when);
   ui_rect(490, 140, 300, 1, 0xC8BFA4A0);
   ui_rect(636, 136, 8, 8, 0xC8BFA4C0);
   if (ui->pauseView == 1) {
      centred(1280, 170, 30, 0xEDE8DCFF, "CONTROLS");
      int per = (CONTROL_LINES + 1) / 2;
      for (int i = 0; i < CONTROL_LINES; i++) {
         float x = 150 + (i / per) * 520, y = 236 + (i % per) * 62;
         ui_text(x, y, 19, 0xC8BFA4FF, kControls[i][0]);
         ui_text(x, y + 26, 16, 0xE6E1D6FF, kControls[i][1]);
      }
      centred(1280, 664, 16, 0x9A958CFF, "B  Back");
      return;
   }
   for (int i = 0; i < PAUSE_COUNT; i++) {
      char up[32];
      size_t k = 0;
      for (; kPauseItems[i][k] && k < sizeof(up) - 1; k++) up[k] = (char)toupper((unsigned char)kPauseItems[i][k]);
      up[k] = 0;
      int on = i == ui->pauseSel;
      float size = on ? 32.0f : 28.0f, y = 186 + i * 56 + (on ? -2.0f : 0.0f), tw = ui_text_width(size, up);
      if (on) {
         ui_rect(640 - tw * 0.5f - 52, y + size * 0.5f, 34, 2, 0xC8BFA4FF);
         ui_rect(640 + tw * 0.5f + 18, y + size * 0.5f, 34, 2, 0xC8BFA4FF);
      }
      ui_text(640 - tw * 0.5f, y, size, on ? 0xF7F2E6FF : 0x8A867CFF, up);
   }
   ui_rect(490, 586, 300, 1, 0xC8BFA4A0);
   centred(1280, 604, 18, 0xB4AE9FFF, kPauseHelp[ui->pauseSel]);
   centred(1280, 664, 16, 0x9A958CFF, "A  Select        B  Resume");
}

// ---------------------------------------------------------------------------------------
// Armour on the third-person body (round 22): each piece the player wears is its own small
// file (player3p/armour/, listed in index.txt by armour and race kind), posed as the body.

#define WORN_MAX 10
typedef struct {
   uint32_t form;
   uint8_t kind;
   char name[24];
} WornIndex;
static WornIndex *gWornIndex;
static int gWornIndexCount = -1; // -1: not read yet
static Actors gWorn[WORN_MAX];
static int gWornCount;
static uint32_t gWornKey = 0xFFFFFFFFu;

static void worn_index_load(const char *sd)
{
   gWornIndexCount = 0;
   char path[256];
   snprintf(path, sizeof(path), "%s/wiiu/mudcrab/player3p/armour/index.txt", sd);
   uint32_t size = 0;
   char *text = (char *)read_file_progress(path, &size, NULL, 0, 0, NULL);
   if (!text) return;
   int lines = 1;
   for (uint32_t i = 0; i < size; i++) lines += text[i] == '\n';
   gWornIndex = calloc((size_t)lines, sizeof(WornIndex));
   char *at = text, *end = text + size;
   while (gWornIndex && at < end) {
      char *nl = memchr(at, '\n', (size_t)(end - at));
      if (!nl) nl = end;
      char line[80];
      size_t len = (size_t)(nl - at) < sizeof(line) - 1 ? (size_t)(nl - at) : sizeof(line) - 1;
      memcpy(line, at, len);
      line[len] = 0;
      unsigned form, kind;
      char name[24];
      if (sscanf(line, "%x %u %23s", &form, &kind, name) == 3 && gWornIndexCount < lines) {
         WornIndex *w = &gWornIndex[gWornIndexCount++];
         w->form = form;
         w->kind = (uint8_t)kind;
         snprintf(w->name, sizeof(w->name), "%s", name);
      }
      at = nl + 1;
   }
   free(text);
}

static void worn_free(void)
{
   for (int i = 0; i < gWornCount; i++) actors_free(&gWorn[i]);
   gWornCount = 0;
   gWornKey = 0xFFFFFFFFu;
}

// Puts the body together for what the player wears: loads the pieces when that changes (and
// when the body was loaded again), and builds the naked body around them.
static void worn_update(const char *sd, Actors *body, const Inventory *inv, int race, int female, int bodyChanged)
{
   if (gWornIndexCount < 0) worn_index_load(sd);
   int kind = (female ? 3 : 0) + (race == 5 ? 1 : race == 0 ? 2 : 0); // Khajiit, Argonian
   uint32_t key = 2166136261u ^ (uint32_t)kind;
   for (int e = 0; e < inv->count; e++) {
      const Item *it = &gItems.items[inv->entries[e].item];
      if (inv->entries[e].equipped && it->kind == ITEM_ARMOUR) key = (key ^ it->form) * 16777619u;
   }
   if (key == gWornKey && !bodyChanged) return;
   worn_free();
   gWornKey = key;
   uint32_t covered = 0;
   for (int e = 0; e < inv->count && gWornCount < WORN_MAX; e++) {
      const Item *it = &gItems.items[inv->entries[e].item];
      if (!inv->entries[e].equipped || it->kind != ITEM_ARMOUR) continue;
      const WornIndex *w = NULL;
      for (int k = 0; k < gWornIndexCount && !w; k++)
         if (gWornIndex[k].form == it->form && gWornIndex[k].kind == kind) w = &gWornIndex[k];
      for (int k = 0; k < gWornIndexCount && !w; k++) // another race's, rather than nothing
         if (gWornIndex[k].form == it->form && gWornIndex[k].kind / 3 == kind / 3) w = &gWornIndex[k];
      if (!w) continue;
      char file[64];
      snprintf(file, sizeof(file), "player3p/armour/%s", w->name);
      actors_load(&gWorn[gWornCount], sd, file, NULL, NULL);
      if (!gWorn[gWornCount].loaded || gWorn[gWornCount].actorCount < 1) {
         actors_free(&gWorn[gWornCount]);
         continue;
      }
      actors_show(&gWorn[gWornCount], 0, 0); // shown once posed as the body
      gWornCount++;
      covered |= it->slots;
   }
   // An older pack has no naked pieces: the body keeps its clothes, and no armour goes on it.
   if (!actors_compose(body, 0, covered)) worn_free(), gWornKey = key;
}

// Draws the armour on the body (after the body was drawn this frame).
static void worn_draw(const Actors *body, const void *frame, uint32_t frameSize, Mat4 viewProj, const float cam[3])
{
   for (int i = 0; i < gWornCount; i++)
      if (actors_borrow_pose(&gWorn[i], 0, body, 0)) actors_draw(&gWorn[i], frame, frameSize, viewProj, cam, 40.0f);
}

// The Character Menu's Map, on the TV: all of Skyrim with its holds' cities, the places found,
// the quest targets and where you are. (On the GamePad the world map page opens with it, to tap
// a place and travel there.)
static void draw_tv_world_map(const World *w, const Player *player)
{
   ui_begin(UI_TV, 1280.0f, 720.0f);
   ui_rect(0, 0, 1280, 720, 0x080808FF);
   if (!gWorldMapReady) {
      ui_text(640 - ui_text_width(24, "No map of Skyrim was packed.") * 0.5f, 340, 24, 0xC8C2B6FF, "No map of Skyrim was packed.");
      ui_end();
      return;
   }
   const float *r = gWorldMapRect;
   float s = fminf(1240.0f / r[2], 660.0f / r[3]);
   float mw = r[2] * s, mh = r[3] * s, ox = (1280.0f - mw) * 0.5f, oy = (720.0f - mh) * 0.5f + 10.0f;
   ui_image(&gWorldMap, ox, oy, mw, mh);
#define TVMAP_X(x) (ox + ((x) - r[0]) * s)
#define TVMAP_Y(z) (oy + ((z) - r[1]) * s)
   for (int pass = 0; pass < 2; pass++)
      for (int i = 0; i < gPoiCount; i++) {
         if (!poi_on_world_map(i) || !poi_shown(i)) continue;
         const Poi *p = &gPois[i];
         int big = place_is_city(p->kind);
         if (big != pass) continue;
         float sx = TVMAP_X(p->pos[0]), sy = TVMAP_Y(p->pos[2]);
         place_dot(sx, sy, p->kind, poi_can_travel(i), 0);
         if (big) ui_text(sx + 10, sy - 8, 17, 0xF4E8C0FF, p->name);
      }
   int here = w->area >= 0 && w->area < gAreaCount ? w->area : 0;
   if (gAreas[here].world == gWorldMapWorld && !area_is_interior(here)) {
      float targets[8 * 3];
      int tc = quests_targets(targets, 8);
      for (int k = 0; k < tc; k++) {
         float sx = TVMAP_X(targets[k * 3]), sy = TVMAP_Y(targets[k * 3 + 2]);
         ui_rect(sx - 7, sy - 7, 14, 14, 0x101010FF);
         ui_rect(sx - 4, sy - 4, 8, 8, 0xF4F4F4FF);
      }
      you_marker(TVMAP_X(player->feet[0]), TVMAP_Y(player->feet[2]), player->yaw);
   }
#undef TVMAP_X
#undef TVMAP_Y
   ui_rect(0, 0, 1280, 38, 0x000000A0);
   ui_text(24, 9, 20, 0xEDE8DCFF, "Map");
   const char *help = "Tap a place on the GamePad to travel    B: back";
   ui_text(1256 - ui_text_width(16, help), 12, 16, 0x9A958CFF, help);
   ui_end();
}

static void draw_pad_overlay(const PadUi *ui, const World *w, const Player *player, const float cam[3],
                             const FrameStats *st, const float mapOffset[2], const Conversation *conv, const char *sd,
                             const Marker *marker)
{
   (void)sd;
   ui_begin(UI_DRC, 854.0f, 480.0f);
   if (ui->page == PAGE_TALK) {
      ui_rect(0, 0, 854, 480, 0x0C0C10FF);
      const char *name = dialogue_name(&w->dialogue, conv->actor);
      ui_text(24, 16, 24, 0xEDE8DCFF, name[0] ? name : "Conversation");
      ui_rect(24, 48, 806, 2, 0x5A564EFF);
      if (conv->menu) {
         for (int i = 0; i < conv->optionCount; i++) {
            float y = 60 + i * TALK_ROW;
            int on = i == conv->selected || ui->pressed == BTN_OPTION0 + i;
            if (on) ui_rect(16, y, 822, TALK_ROW - 2, 0x2E2A22F0);
            ui_text(28, y + 7, 19, on ? 0xF4EFE2FF : 0xBDB8ACFF, conversation_option(&w->dialogue, conv, i));
         }
      } else {
         const char *line = speech_subtitle(&w->dialogue, &conv->speech);
         if (line) ui_text(28, 80, 18, 0xBDB8ACFF, "...");
         ui_text(28, 440, 15, 0x6E6A62FF, "A or B: skip ahead");
      }
      ui_end();
      return;
   }
   int here = w->area >= 0 && w->area < gAreaCount ? w->area : 0;
   int myWorld = gAreas[here].world;
   char clock[24];
   clock_text(gJournalHours, clock, sizeof(clock));
   if (ui->page == PAGE_MAP) {
      ui_image(&gMap.texture, mapOffset[0], mapOffset[1], MAP_W, MAP_H);
      float halfH = kZoom[ui->zoom], halfW = halfH * MAP_W / MAP_H;
      // Named places (outdoors): the map's own markers.
      for (int i = 0; i < gPoiCount && !area_is_interior(here); i++) {
         if (!poi_in_world(i, myWorld) || !poi_shown(i)) continue;
         float sx, sy;
         map_to_screen(halfW, halfH, cam, gPois[i].pos, &sx, &sy);
         if (sx < 8 || sx > MAP_W - 8 || sy < 8 || sy > MAP_H - 8) continue;
         place_dot(sx, sy, gPois[i].kind, poi_can_travel(i), 0);
         if (ui->zoom >= 1 || place_is_city(gPois[i].kind)) ui_text(sx + 10, sy - 7, 14, 0xF4EFE2E0, gPois[i].name);
      }
      // Doors to other areas: labelled when close in, a mark otherwise.
      for (uint32_t i = 0; i < w->objects.doorCount; i++) {
         const ObjDoor *d = &w->objects.doors[i];
         float sx, sy;
         map_to_screen(halfW, halfH, cam, d->position, &sx, &sy);
         if (sx < 8 || sx > MAP_W - 8 || sy < 8 || sy > MAP_H - 8) continue;
         ui_rect(sx - 5, sy - 5, 10, 10, 0x1A1408FF);
         ui_rect(sx - 3, sy - 3, 6, 6, 0xE8C860FF);
         if (ui->zoom <= 1) {
            const char *label = (int)d->target < gAreaCount ? gAreas[d->target].name : "Door";
            ui_text(sx + 9, sy - 7, 14, 0xF4E8C0FF, label);
         }
      }
      // People: pale dots, red when they are after you, grey when they have fallen.
      for (uint32_t i = 0; i < w->actors.actorCount; i++) {
         const Actor *ac = &w->actors.actors[i];
         float sx, sy;
         map_to_screen(halfW, halfH, cam, ac->pos, &sx, &sy);
         if (sx < 4 || sx > MAP_W - 4 || sy < 4 || sy > MAP_H - 4) continue;
         uint32_t c = ac->state == ST_DEAD ? 0x707070FF : ac->hostile ? 0xE03A28FF : 0xD8E4F0FF;
         if (w->shops.loaded && shop_sells(&w->shops, (int)i) && ac->state != ST_DEAD) c = 0x8FD07AFF; // merchants
         ui_rect(sx - 3, sy - 3, 6, 6, 0x101010C0);
         ui_rect(sx - 2, sy - 2, 4, 4, c);
      }
      {
         float targets[8 * 3];
         int tc = quests_targets(targets, 8);
         for (int k = 0; k < tc; k++) {
            float sx, sy;
            map_to_screen(halfW, halfH, cam, targets + k * 3, &sx, &sy);
            sx = fmaxf(10, fminf(MAP_W - 10, sx)); // off the map: held at its edge
            sy = fmaxf(10, fminf(MAP_H - 10, sy));
            ui_rect(sx - 8, sy - 8, 16, 16, 0x101010FF);
            ui_rect(sx - 5, sy - 5, 10, 10, 0xF4F4F4FF);
         }
      }
      if (marker->set) {
         float sx, sy;
         map_to_screen(halfW, halfH, cam, marker->pos, &sx, &sy);
         if (sx > 4 && sx < MAP_W - 4 && sy > 4 && sy < MAP_H - 4) {
            ui_rect(sx - 7, sy - 7, 14, 14, 0x0A1430FF);
            ui_rect(sx - 5, sy - 5, 10, 10, 0x4A9AF0FF);
         }
      }
      you_marker(MAP_W * 0.5f, MAP_H * 0.5f, player->yaw);
      ui_rect(MAP_W * 0.5f - 14, 8, 28, 28, 0x00000080);
      ui_text(MAP_W * 0.5f - 7, 14, 18, 0xF0E0C0FF, "N");
   } else if (ui->page == PAGE_WORLD) {
      // All of Skyrim: the picture, panned and zoomed, with every place the map knows.
      float s = wm_scale(ui);
      const float *r = gWorldMapRect;
      float vx0 = ui->wmCentre[0] - MAP_W * 0.5f / s, vx1 = ui->wmCentre[0] + MAP_W * 0.5f / s;
      float vz0 = ui->wmCentre[1] - MAP_H * 0.5f / s, vz1 = ui->wmCentre[1] + MAP_H * 0.5f / s;
      float ix0 = fmaxf(vx0, r[0]), ix1 = fminf(vx1, r[0] + r[2]), iz0 = fmaxf(vz0, r[1]), iz1 = fminf(vz1, r[1] + r[3]);
      if (gWorldMapReady && ix1 > ix0 && iz1 > iz0) {
         float sx0, sy0, sx1, sy1;
         wm_to_screen(ui, ix0, iz0, &sx0, &sy0);
         wm_to_screen(ui, ix1, iz1, &sx1, &sy1);
         ui_image_uv(&gWorldMap, sx0, sy0, sx1 - sx0, sy1 - sy0, (ix0 - r[0]) / r[2], (iz0 - r[1]) / r[3], (ix1 - r[0]) / r[2],
                     (iz1 - r[1]) / r[3]);
      }
      for (int pass = 0; pass < 2; pass++) // the small places first, cities on top
         for (int i = 0; i < gPoiCount; i++) {
            if (!poi_on_world_map(i)) continue;
            const Poi *p = &gPois[i];
            int big = place_is_city(p->kind);
            if (big != pass) continue;
            if (!poi_shown(i) && i != ui->wmSel) continue;
            float sx, sy;
            wm_to_screen(ui, p->pos[0], p->pos[2], &sx, &sy);
            if (sx < 6 || sx > MAP_W - 6 || sy < 6 || sy > MAP_H - 6) continue;
            place_dot(sx, sy, p->kind, poi_can_travel(i), i == ui->wmSel);
            int label = big || (ui->wmZoom >= 1 && poi_found(i)) || i == ui->wmSel;
            if (label) ui_text(sx + 10, sy - 7, big ? 16 : 13, big ? 0xF4E8C0FF : 0xE6E1D6E0, p->name);
         }
      if (myWorld == gWorldMapWorld && !area_is_interior(here)) {
         float sx, sy;
         wm_to_screen(ui, player->feet[0], player->feet[2], &sx, &sy);
         if (sx > 4 && sx < MAP_W - 4 && sy > 4 && sy < MAP_H - 4) you_marker(sx, sy, player->yaw);
         float targets[8 * 3];
         int tc = quests_targets(targets, 8);
         for (int k = 0; k < tc; k++) {
            wm_to_screen(ui, targets[k * 3], targets[k * 3 + 2], &sx, &sy);
            if (sx < 6 || sx > MAP_W - 6 || sy < 6 || sy > MAP_H - 6) continue;
            ui_rect(sx - 7, sy - 7, 14, 14, 0x101010FF);
            ui_rect(sx - 4, sy - 4, 8, 8, 0xF4F4F4FF);
         }
      }
      // The place picked: what it is, and the way there.
      if (ui->wmSel >= 0 && ui->wmSel < gPoiCount) {
         const Poi *p = &gPois[ui->wmSel];
         ui_rect(12, MAP_H - 76, 434, 66, 0x0C0C10E0);
         frame_rect(12, MAP_H - 76, 434, 66, 0x5A564EFF);
         ui_text(26, MAP_H - 64, 19, 0xF4EFE2FF, p->name);
         char sub[64];
         snprintf(sub, sizeof(sub), "%s%s", place_kind(p->kind), poi_found(ui->wmSel) ? "" : poi_can_travel(ui->wmSel) ? "" : "  -  not yet discovered");
         ui_text(26, MAP_H - 36, 13, 0x9A958CFF, sub);
         if (poi_can_travel(ui->wmSel)) draw_button(BTN_FAST_TRAVEL, ui, 1);
      } else {
         pill(12, MAP_H - 46, 13, 0xBDB8ACFF, "Drag to look around. Tap a place to travel there.");
      }
   } else {
      ui_rect(0, 0, MAP_W, MAP_H, 0x0C0C10FF);
   }
   if (ui->page == PAGE_MAP || ui->page == PAGE_WORLD) {
      // Where you are and the time, out of the way in the corner; the zoom on the right.
      char where[96];
      snprintf(where, sizeof(where), "%s   %s%s", gAreas[here].name, clock, player->flying ? "   (flying)" : "");
      pill(12, 12, 17, 0xEDE8DCFF, where);
      draw_button(BTN_ZOOM_IN, ui, 0);
      draw_button(BTN_ZOOM_OUT, ui, 0);
      draw_button(BTN_WORLD, ui, 0);
   } else if (ui->page == PAGE_SYSTEM) {
      static const char *sub[] = {"Make a new save or a quicksave", "Pick up an earlier save", "Rest for an hour",
                                  "What the buttons do", "Leave for the title screen", "The game itself on this screen"};
      for (int b = BTN_SAVE; b <= BTN_MIRROR; b++) {
         float x, y, bw, bh;
         button_rect((Button)b, ui, &x, &y, &bw, &bh);
         int pressed = ui->pressed == b;
         ui_rect(x, y, bw, bh, pressed ? 0x3A3428F0 : 0x16161CF0);
         frame_rect(x, y, bw, bh, pressed ? 0xC8BFA4FF : 0x4A463EFF);
         ui_rect(x + 18, y + 24, 30, 3, 0xC8BFA4FF);
         const char *label = b == BTN_WAIT ? "Wait 1 Hour" : button_label((Button)b, ui);
         // Inside the tile: the title shrinks to fit, the line under it wraps.
         float ls = fit_size(26, label, bw - 36);
         ui_text(x + 18, y + 46 + (26 - ls) * 0.5f, ls, 0xF4EFE2FF, label);
         ui_wrapped(x + 18, y + 88, bw - 36, 14, 18, 0x9A958CFF, sub[b - BTN_SAVE], y + bh - 14);
      }
      // How the game is running, small along the bottom.
      char line[160];
      if (st->worstMs > 50.0f)
         snprintf(line, sizeof(line), "%.0f fps   cpu %.1f ms   slowest %.0f ms%s%s   %u obj  %u npc", st->fps, st->cpuMs, st->worstMs,
                  st->worstWhy ? ": " : "", st->worstWhy ? st->worstWhy : "", w->objects.lastDrawn, w->actors.lastDrawn);
      else
         snprintf(line, sizeof(line), "%.0f fps   cpu %.1f ms   %u obj  %u grass  %u npc", st->fps, st->cpuMs, w->objects.lastDrawn,
                  grass_drawn(), w->actors.lastDrawn);
      ui_text(35, 396, 13, 0x6E6A62FF, line);
      ui_text(35, 20, 16, 0x9A958CFF, gAreas[here].name);
      ui_text(MAP_W - 35 - ui_text_width(16, clock), 20, 16, 0x9A958CFF, clock);
   } else if (ui->page == PAGE_DEV) {
      ui_text(20, 16, 24, 0xE8C860FF, "Developer Menu");
      ui_text(250, 22, 14, 0x9A958CFF, "For testing. Click both sticks again to close.");
      for (int i = 0; i < DEV_COUNT; i++) {
         float x, y, bw, bh;
         Button b = (Button)(BTN_DEV0 + i);
         button_rect(b, ui, &x, &y, &bw, &bh);
         int on = i == DEV_GOD && gDevGod;
         int pressed = ui->pressed == (int)b;
         ui_rect(x, y, bw, bh, pressed ? 0x3A3428F0 : on ? 0x2A3A22F0 : 0x16161CF0);
         frame_rect(x, y, bw, bh, on ? 0x8FD07AFF : pressed ? 0xC8BFA4FF : 0x4A463EFF);
         ui_wrapped(x + 14, y + 22, bw - 24, 19, 24, 0xF4EFE2FF, kDevLabels[i], y + 80);
         ui_wrapped(x + 14, y + 84, bw - 24, 13, 17, 0x9A958CFF, i == DEV_GOD ? (gDevGod ? "ON: can't be hurt" : "OFF") : kDevHelp[i], y + bh - 6);
      }
   } else if (ui->page == PAGE_PAUSE) {
      ui_text(40, 18, 26, 0xEDE8DCFF, ui->pauseView == 1 ? "Controls" : "Paused");
      ui_rect(40, 58, MAP_W - 80, 2, 0x5A564EFF);
      if (ui->pauseView == 1) {
         int per = (CONTROL_LINES + 1) / 2;
         for (int i = 0; i < CONTROL_LINES; i++) {
            float x = 36 + (i / per) * 410, y = 74 + (i % per) * 56;
            ui_text(x, y, 17, 0xC8BFA4FF, kControls[i][0]);
            ui_wrapped(x, y + 22, 380, 14, 18, 0xE6E1D6FF, kControls[i][1], y + 56);
         }
         draw_button(BTN_BACK, ui, 0);
      } else {
         for (int b = BTN_P0; b <= BTN_P6; b++) draw_button((Button)b, ui, b - BTN_P0 == ui->pauseSel);
         // What the highlighted row does, to the right.
         ui_rect(400, 70, 1, 344, 0x3A3832FF);
         ui_text(424, 84, 22, 0xEDE8DCFF, kPauseItems[ui->pauseSel]);
         ui_wrapped(424, 120, MAP_W - 460, 16, 22, 0x9A958CFF, kPauseHelp[ui->pauseSel], 300);
         char date[64];
         skyrim_date(gDay, date, sizeof(date));
         ui_wrapped(424, 330, MAP_W - 460, 15, 20, 0x6E6A62FF, date, 380);
         ui_text(424, 384, 14, 0x6E6A62FF, "Tap a row, or A.  B or + to resume.");
      }
   } else if (ui->page == PAGE_CONTROLS) {
      ui_text(32, 18, 26, 0xEDE8DCFF, "Controls");
      ui_rect(32, 58, MAP_W - 64, 2, 0x5A564EFF);
      int per = (CONTROL_LINES + 1) / 2;
      for (int i = 0; i < CONTROL_LINES; i++) {
         float x = 36 + (i / per) * 410, y = 74 + (i % per) * 56;
         ui_text(x, y, 17, 0xC8BFA4FF, kControls[i][0]);
         ui_wrapped(x, y + 22, 380, 14, 18, 0xE6E1D6FF, kControls[i][1], y + 56);
      }
      draw_button(BTN_BACK, ui, 0);
   } else if (ui->page == PAGE_CONFIRM) {
      const char *q = ui->confirmLoad >= 0 ? "Load this game?" : "Return to the main menu?";
      ui_text((MAP_W - ui_text_width(28, q)) * 0.5f, 170, 28, 0xEDE8DCFF, q);
      const char *n = ui->confirmLoad >= 0 ? "Anything since your last save will be lost." : "The game is paused. It is autosaved for \"Continue\".";
      ui_text((MAP_W - ui_text_width(16, n)) * 0.5f, 220, 16, 0x9A958CFF, n);
      if (ui->confirmLoad >= 0 && ui->confirmLoad < gSaveCount) draw_save_row(120, 90, MAP_W - 240, 56, 1.0f, &gSaves[ui->confirmLoad], 1);
      draw_button(BTN_YES, ui, ui->confirmYes);
      draw_button(BTN_NO, ui, !ui->confirmYes);
   } else if (ui->page == PAGE_JOURNAL) {
      draw_button(BTN_TAB_QUESTS, ui, ui->journalTab == 0);
      draw_button(BTN_TAB_STATS, ui, ui->journalTab == 1);
      ui_rect(10, 50, MAP_W - 20, 1, 0x5A564EFF);
      if (ui->journalTab == 0) {
         int list[16], n = journal_list(list, 16);
         if (n == 0) ui_text(24, 70, 17, 0x9A958CFF, quests_loaded() ? "No quests yet." : "No quests were packed: run wiiu-pack again.");
         int sel = ui->journalSel < n ? ui->journalSel : 0;
         // The list, as Skyrim's journal: running quests bright, finished ones dimmed.
         for (int k = 0; k < n && k < 8; k++) {
            const Quest *qu = quests_get(list[k]);
            float y = 56 + k * 45;
            if (k == sel) ui_rect(10, y, 220, 43, 0x2E2A22F0);
            if (k == sel) ui_rect(10, y, 3, 43, 0xC8BFA4FF);
            ui_text(22, y + 8, 17, qu->state == 2 ? 0x6E6A62FF : k == sel ? 0xF4EFE2FF : 0xC8C2B6FF, qu->name);
            ui_text(22, y + 28, 12, 0x7C786FFF, qu->state == 2 ? "Completed" : "Main Quest");
         }
         ui_rect(240, 56, 1, MAP_H - 66, 0x3A3832FF);
         if (n > 0) {
            const Quest *qu = quests_get(list[sel]);
            ui_text(256, 62, 24, 0xEDE8DCFF, qu->name);
            float y = 98;
            // Its journal entry, then the objectives (newest first, finished ones crossed off).
            const char *entry = quests_log(list[sel]);
            if (entry) y = ui_wrapped(256, y, 570, 15, 20, 0xC8C2B6FF, entry, 280) + 10;
            ui_text(256, y, 14, 0x8A867CFF, "OBJECTIVES");
            y += 22;
            for (int k = qu->objectiveCount - 1; k >= 0 && y < MAP_H - 20; k--) {
               const QuestObjective *o = &qu->objectives[k];
               if (!o->shown) continue;
               char text[160];
               snprintf(text, sizeof(text), "%s", o->text);
               char *al = strstr(text, "<Alias=");
               if (al) {
                  char *e = strchr(al, '>');
                  char rest[120];
                  snprintf(rest, sizeof(rest), "%s", e ? e + 1 : "");
                  snprintf(al, sizeof(text) - (size_t)(al - text), "%s%s", quests_friend_name(), rest);
               }
               ui_rect(260, y + 6, 7, 7, o->done ? 0x5A564EFF : 0xC8BFA4FF);
               float before = y;
               y = ui_wrapped(276, y, 550, 15, 19, o->done ? 0x6E6A62FF : 0xDAD4C8FF, text, MAP_H - 10);
               if (o->done) ui_rect(274, before + 8, fminf(ui_text_width(15, text), 550) + 4, 1, 0x6E6A62FF);
               y += 4;
            }
            float tx[3];
            if (journal_target(list[sel], tx)) draw_button(BTN_SHOW_ON_MAP, ui, 0);
         }
      } else {
         // General stats.
         char line[96];
         float y = 64;
         skyrim_date(gDay, line, sizeof(line));
         ui_text(24, y, 20, 0xEDE8DCFF, line);
         ui_text(24, y + 28, 16, 0xBDB8ACFF, clock);
         ui_rect(24, y + 56, MAP_W - 48, 1, 0x3A3832FF);
         int done = 0, running = 0, places = 0;
         for (int i = 0; i < quests_count(); i++) {
            done += quests_get(i)->state == 2;
            running += quests_get(i)->state == 1;
         }
         for (int i = 0; i < gPoiCount; i++) places += poi_found(i);
         char played[16];
         format_played(gJournalPlayed, played, sizeof(played));
         struct { const char *name; char value[32]; } rows[6];
         snprintf(rows[0].value, 32, "%d", gDay + 1); rows[0].name = "Days Passed";
         snprintf(rows[1].value, 32, "%s", played); rows[1].name = "Time Played";
         snprintf(rows[2].value, 32, "%u", gJournalGold); rows[2].name = "Gold";
         snprintf(rows[3].value, 32, "%d", running); rows[3].name = "Quests Started";
         snprintf(rows[4].value, 32, "%d", done); rows[4].name = "Quests Completed";
         snprintf(rows[5].value, 32, "%d of %d", places, gPoiCount); rows[5].name = "Locations Discovered";
         for (int r = 0; r < 6; r++) {
            float ry = y + 72 + r * 34;
            ui_text(24, ry, 17, 0xC8C2B6FF, rows[r].name);
            ui_text(MAP_W - 40 - ui_text_width(17, rows[r].value), ry, 17, 0xF4EFE2FF, rows[r].value);
            ui_rect(24, ry + 26, MAP_W - 48, 1, 0x24221EFF);
         }
      }
   } else if (ui->page == PAGE_SAVE) {
      ui_text(32, 18, 26, 0xEDE8DCFF, "Save");
      ui_rect(32, 58, MAP_W - 64, 2, 0x5A564EFF);
      draw_button(BTN_NEW_SAVE, ui, 0);
      draw_button(BTN_QUICK_SAVE, ui, 0);
      draw_button(BTN_BACK, ui, 0);
      if (!quests_can_save()) ui_text(40, 142, 16, 0xE0A070FF, "You can't save right now.");
      ui_text(40, 168, 15, 0x8A867CFF, "Recent saves");
      for (int i = 0; i < 3 && i < gSaveCount; i++) draw_save_row(32, 190 + i * 74, MAP_W - 64, 66, 1.0f, &gSaves[i], 0);
   } else if (ui->page == PAGE_LOAD) {
      ui_text(32, 18, 26, 0xEDE8DCFF, "Load");
      ui_rect(32, 58, MAP_W - 64, 2, 0x5A564EFF);
      draw_button(BTN_BACK, ui, 0);
      if (gSaveCount == 0) ui_text(36, 80, 17, 0x9A958CFF, "No saves yet.");
      for (int k = 0; k < SLOT_BUTTONS && gSlotFirst + k < gSaveCount; k++) {
         float x, y, bw, bh;
         button_rect((Button)(BTN_SLOT0 + k), ui, &x, &y, &bw, &bh);
         draw_save_row(x, y, bw, bh + 2, 1.0f, &gSaves[gSlotFirst + k], ui->pressed == BTN_SLOT0 + k);
      }
      if (gSlotFirst > 0) draw_button(BTN_SLOT_UP, ui, 0);
      if (gSlotFirst + SLOT_BUTTONS < gSaveCount) draw_button(BTN_SLOT_DOWN, ui, 0);
   }
   // The tabs along the bottom.
   ui_rect(0, TAB_Y, 854, 480 - TAB_Y, 0x0E0E12FA);
   ui_rect(0, TAB_Y, 854, 1, 0x5A564EFF);
   for (int b = 0; b < TAB_COUNT; b++) {
      int active = (b == BTN_MAP && (ui->page == PAGE_MAP || ui->page == PAGE_WORLD)) || (b == BTN_JOURNAL && ui->page == PAGE_JOURNAL) ||
                   (b == BTN_SYSTEM && (ui->page == PAGE_SYSTEM || ui->page == PAGE_SAVE || ui->page == PAGE_LOAD ||
                                        ui->page == PAGE_CONTROLS || ui->page == PAGE_CONFIRM));
      float x = b * TAB_W;
      if (ui->pressed == b) ui_rect(x, TAB_Y + 1, TAB_W, 480 - TAB_Y - 1, 0x2E2A22F0);
      if (active) ui_rect(x + 30, TAB_Y + 1, TAB_W - 60, 3, 0xC8BFA4FF);
      if (b) ui_rect(x, TAB_Y + 14, 1, 480 - TAB_Y - 28, 0x2A2824FF);
      const char *label = button_label((Button)b, ui);
      ui_text(x + (TAB_W - ui_text_width(20, label)) * 0.5f, TAB_Y + 18, 20, active ? 0xF4EFE2FF : 0x9A958CFF, label);
   }
   ui_end();
}

// The nearest usable door, or -1.
static int nearby_door(const World *w, const Player *p, const float look[3])
{
   int best = -1;
   float bestD = DOOR_REACH;
   for (uint32_t i = 0; i < w->objects.doorCount; i++) {
      const ObjDoor *d = &w->objects.doors[i];
      if ((int)d->target >= gAreaCount || (int)d->target == w->area) continue;
      float dx = d->position[0] - p->feet[0], dz = d->position[2] - p->feet[2];
      float dist = sqrtf(dx * dx + dz * dz);
      // In front of you (within about 50 degrees), or close enough to touch.
      float facing = dist > 0.01f ? (dx * look[0] + dz * look[2]) / (dist * fmaxf(0.01f, hypotf(look[0], look[2]))) : 1.0f;
      if (dist > 1.6f && facing < 0.65f) continue;
      if (dist < bestD && fabsf(d->position[1] - p->feet[1]) < 6.0f) {
         bestD = dist;
         best = (int)i;
      }
   }
   return best;
}

// ---------------------------------------------------------------------------------------
// The player's health, magicka and stamina, the weapon and the Flames spell.

#define WEAPON_REACH 2.1f       // render units in front of the eye
#define SWING_SKILL 1.5f        // a swing does the weapon's damage times this
#define POWER_FACTOR 2.3f
#define POWER_HOLD 0.4f         // seconds ZR is held for a power attack
#define POWER_STAMINA 25.0f
#define SPRINT_STAMINA 12.0f    // per second
#define MAX_PARTICLES 128 // the spell stream, and a shout's breath (round 22)

typedef struct {
   float health, magicka, stamina, max;
   float sinceHurt, sinceCast, sinceTired;
   float flashH, flashM, flashS;
   float hurt;           // red flash, 0..1
   float deadTime;       // > 0 while dead
   int weaponOut;
   float zrHeld;
   int zrDown, powerQueued;
   float hudAlpha;
} Fighter;

typedef struct {
   float pos[3], vel[3], age, life, seed;
   int element; // FIRE_*: what the spell or shout was
} Particle;

static Particle gFlames[MAX_PARTICLES];
static int gFlameCount;
static float gFlameSpawn;

static void fighter_reset(Fighter *f, float health)
{
   memset(f, 0, sizeof(*f));
   f->max = 100.0f;
   f->health = health > 0 ? health : f->max;
   f->magicka = f->stamina = f->max;
   f->weaponOut = 1;
   gFlameCount = 0;
}

static void regen(float *v, float max, float since, float delay, float rate, float dt)
{
   if (since > delay && *v < max) *v = fminf(max, *v + rate * dt);
}

// A shout's breath (Fire Breath, Frost Breath): a broad cone from the mouth, all at once.
static void shout_breath(int element, const float from[3], const float dir[3], int count)
{
   for (int b = 0; b < count && gFlameCount < MAX_PARTICLES; b++) {
      Particle *p = &gFlames[gFlameCount++];
      float jx = ((rand() & 255) / 255.0f - 0.5f) * 2.0f, jy = ((rand() & 255) / 255.0f - 0.5f) * 1.2f;
      float speed = 9.0f + (rand() & 255) / 255.0f * 6.0f;
      for (int k = 0; k < 3; k++) p->pos[k] = from[k] + dir[k] * 0.6f;
      p->pos[1] -= 0.25f;
      p->vel[0] = (dir[0] + jx * 0.3f * -dir[2]) * speed;
      p->vel[1] = (dir[1] + jy * 0.25f) * speed;
      p->vel[2] = (dir[2] + jx * 0.3f * dir[0]) * speed;
      p->age = -(float)(b % 16) * 0.025f; // a breath that lasts a moment, not one frame
      p->life = 0.6f + (rand() & 255) / 255.0f * 0.3f;
      p->seed = (rand() & 1023) / 37.0f;
      p->element = element;
   }
}

// The spell streaming from the left hand: `element` is FIRE_*.
static void update_flames(float dt, int casting, int element, const float hand[3], const float dir[3])
{
   int n = 0;
   for (int i = 0; i < gFlameCount; i++) {
      Particle *p = &gFlames[i];
      p->age += dt;
      if (p->age >= p->life) continue;
      if (p->age > 0.0f) { // (a shout's later breaths wait their turn)
         for (int k = 0; k < 3; k++) p->pos[k] += p->vel[k] * dt;
         p->vel[1] += (p->element == FIRE_FROST ? -0.6f : 1.2f) * dt; // flames rise a little; cold sinks
      }
      gFlames[n++] = *p;
   }
   gFlameCount = n;
   if (!casting) return;
   gFlameSpawn += dt;
   float every = element == FIRE_HEAL ? 0.05f : 0.018f;
   while (gFlameSpawn > every && gFlameCount < MAX_PARTICLES) {
      gFlameSpawn -= every;
      Particle *p = &gFlames[gFlameCount++];
      float jx = ((rand() & 255) / 255.0f - 0.5f) * 0.9f, jy = ((rand() & 255) / 255.0f - 0.5f) * 0.6f;
      p->element = element;
      p->seed = (rand() & 1023) / 37.0f;
      p->age = 0.0f;
      if (element == FIRE_HEAL) {
         // Healing: a soft golden glow that rises about the hand.
         for (int k = 0; k < 3; k++) p->pos[k] = hand[k];
         p->pos[0] += jx * 0.2f;
         p->pos[2] += jy * 0.2f;
         p->vel[0] = jx * 0.3f;
         p->vel[1] = 0.6f;
         p->vel[2] = jy * 0.3f;
         p->life = 0.5f;
         continue;
      }
      float speed = (element == FIRE_SHOCK ? 13.0f : 8.0f) + (rand() & 255) / 255.0f * 3.0f;
      float spread = element == FIRE_SHOCK ? 0.07f : 0.18f; // lightning keeps to a line
      for (int k = 0; k < 3; k++) p->pos[k] = hand[k] + dir[k] * 0.15f;
      p->vel[0] = (dir[0] + jx * spread) * speed;
      p->vel[1] = (dir[1] + jy * spread) * speed;
      p->vel[2] = (dir[2] - jx * spread * dir[0]) * speed;
      p->life = (element == FIRE_SHOCK ? 0.34f : 0.42f) + (rand() & 255) / 255.0f * 0.15f;
   }
}

// Drinks the best potion (or eats the best food) that restores `what`. Returns the item or -1.
static int quick_drink(Inventory *inv, int what)
{
   int best = -1;
   float bestMag = 0.0f;
   for (int e = 0; e < inv->count; e++) {
      const Item *it = &gItems.items[inv->entries[e].item];
      if ((it->kind == ITEM_POTION || it->kind == ITEM_FOOD) && it->restores == what) {
         float m = it->magnitude + (it->kind == ITEM_POTION ? 1000.0f : 0.0f); // potions before food
         if (m > bestMag) {
            bestMag = m;
            best = inv->entries[e].item;
         }
      }
   }
   if (best >= 0) inv_remove(inv, best, 1);
   return best;
}

static void apply_item(Fighter *me, int item)
{
   if (item < 0) return;
   const Item *it = &gItems.items[item];
   float m = it->magnitude > 0 ? it->magnitude : 5.0f;
   if (it->restores == RESTORE_HEALTH) me->health = fminf(me->max, me->health + m);
   else if (it->restores == RESTORE_MAGICKA) me->magicka = fminf(me->max, me->magicka + m);
   else if (it->restores == RESTORE_STAMINA) me->stamina = fminf(me->max, me->stamina + m);
}

static float weapon_damage(const Inventory *inv)
{
   if (!gItems.loaded) return 8.0f; // no items packed: the steel sword
   return inv_weapon_damage(inv);
}

// Armour takes a share of every blow, as in Skyrim (up to 80%).
static float armour_factor(const Inventory *inv)
{
   float a = gItems.loaded ? inv_armour(inv) : 60.0f;
   float r = a / (a + 120.0f);
   return 1.0f - (r > 0.8f ? 0.8f : r);
}

static void equip_weapon_visual(const Inventory *inv)
{
   if (!gItems.loaded) {
      fpview_set_weapon(0);
      return;
   }
   fpview_set_weapon(inv->weapon < 0 ? -1 : (int)inv_weapon_variant(inv));
}

// ---------------------------------------------------------------------------------------
// Work for the other two cores each frame: the people's thinking on one, the grass and the
// list of what is on screen on the other.

typedef struct {
   Actors *a;
   const Terrain *t;
   Objects *o;
   float cam[3];
   ActPlayer pl;
   float dt;
   float push[3];
   float hurt;
} AiJob;

static void ai_job(void *arg)
{
   AiJob *j = arg;
   j->push[0] = j->push[1] = j->push[2] = 0.0f;
   j->hurt = actors_update(j->a, j->t, j->o, j->cam, &j->pl, j->dt, j->push);
}

typedef struct {
   const Terrain *t;
   Objects *o;
   float cam[3];
   Mat4 viewProj;
   float maxDistance;
   int grassBuilt;
} SceneJob;

static void scene_job(void *arg)
{
   SceneJob *j = arg;
   j->grassBuilt = grass_update(j->t, j->o, j->cam);
   objects_cull(j->o, j->viewProj, j->cam, j->maxDistance, 0.0f);
}

// ---------------------------------------------------------------------------------------
// In the world. Returns 1 to go back to the title menu, 0 to quit, or sets *error.

static void bearing_to(const float from[3], const float to[3], HudMarker *m)
{
   m->bearing = atan2f(to[0] - from[0], -(to[2] - from[2]));
}

static float speaker_volume(const float cam[3], const float at[3])
{
   float d = sqrtf((at[0] - cam[0]) * (at[0] - cam[0]) + (at[1] - cam[1]) * (at[1] - cam[1]) + (at[2] - cam[2]) * (at[2] - cam[2]));
   float v = 1.0f - (d - 2.0f) / 28.0f;
   return (v < 0 ? 0 : v > 1 ? 1 : v) * settings_voice_volume();
}

static float speaker_pan(const float cam[3], float yaw, const float at[3])
{
   float dx = at[0] - cam[0], dz = at[2] - cam[2];
   float l = sqrtf(dx * dx + dz * dz);
   if (l < 1e-3f) return 0.0f;
   return (dx * cosf(yaw) + dz * sinf(yaw)) / l; // along the player's right
}

static int shop_open(const Shops *s, int actor, float hour)
{
   if (!shop_sells(s, actor)) return 0;
   const Shop *sh = &s->shops[actor];
   if (sh->opens == sh->closes || sh->closes == 0) return 1;
   if (sh->opens < sh->closes) return hour >= sh->opens && hour < sh->closes;
   return hour >= sh->opens || hour < sh->closes; // open past midnight
}

// `uniforms`: GPU memory for the frame uniforms: [frame parity][TV, GamePad, first person],
// UNIFORM_SLOT apart.
static int run_world(const char *sd, void *uniforms, const char *loadFile, const char **error)
{
   static World world; // large: keep it off the stack
   static SaveGame save;
   memset(&save, 0, sizeof(save));
   saver_flush();
   int resumed = loadFile && loadFile[0] && load_save(loadFile, &save) && area_packed(sd, save.area);
   int startArea = resumed ? save.area : 0;
   // A save from before the full map (or another pack run): the tile that holds the spot.
   if (resumed && gAreas[startArea].hasCore) {
      int t = tile_at(gAreas[startArea].world, save.feet[0], save.feet[2]);
      if (t >= 0 && area_packed(sd, t)) startArea = t;
   }
   // A new game with the quests packed begins where the opening does: on the cart to Helgen.
   int opening = 0;
   float openingAt[4] = {0, 0, 0, 0};
   if (!resumed && quests_loaded()) {
      char prefix[32];
      if (quests_start_area(prefix, sizeof(prefix), openingAt)) {
         int a = area_by_prefix(prefix);
         if (a >= 0 && area_packed(sd, a)) {
            startArea = a;
            opening = 1;
         }
      }
   }
   if (resumed) quests_restore(save.hasQuests ? save.quests : ""); // an older save: free play
   else if (quests_loaded()) quests_new_game();
   // What was already searched and picked up (before the area's loot is read).
   gLootTakenCount = resumed ? save.takenCount : 0;
   if (resumed) memcpy(gLootTaken, save.taken, save.takenCount * sizeof(uint32_t));
   // Once per run of the game: the world map picture and the land on the horizon.
   if (!gWorldMapTried) {
      gWorldMapTried = 1;
      loading_progress(0.0f, "Drawing the map of Skyrim");
      worldmap_load(sd);
      loading_progress(0.0f, "Raising the mountains");
      distant_load(sd);
   }
   *error = load_area(&world, sd, startArea, resumed ? "Picking up where you left off" : opening ? "Hey, you. You're finally awake." : "Waking the dragon");
   if (*error) return 0;
   int questMusic = -1; // the quests' music, overriding the area's (-1: the area's own)
   music_set_mode(area_music(startArea));
   music_set_volume(settings_music_volume(), settings_voice_volume());

   // The places on the travel page: the open world and the city.

   Player player;
   if (resumed) player_spawn(&player, &world.terrain, &world.objects, save.feet, save.yaw);
   else if (opening) player_spawn(&player, &world.terrain, &world.objects, openingAt, openingAt[3]);
   else player_spawn(&player, &world.terrain, &world.objects, world.terrain.spawn, world.terrain.spawnYaw);
   Fighter me;
   fighter_reset(&me, resumed ? save.health : 100.0f);
   static Inventory inv;
   if (resumed && save.hasInventory) inv = save.inv;
   gLoadout = (Loadout){SPELL_FLAMES, SHOUT_FORCE};
   if (resumed && save.hasMagic) {
      gLoadout.leftSpell = save.leftSpell >= -1 && save.leftSpell < SPELL_COUNT ? save.leftSpell : SPELL_FLAMES;
      gLoadout.shout = save.shout >= 0 && save.shout < SHOUT_COUNT ? save.shout : SHOUT_FORCE;
   }
   else if (opening) inv_clear(&inv); // a prisoner: the opening gives them rags
   else inv_starting_kit(&inv);
   float played = resumed ? save.played : 0.0f;
   gDay = resumed ? save.day : 0;
   if (resumed) {
      memcpy(gVisited, save.visited, sizeof(gVisited));
      memcpy(gFound, save.found, sizeof(gFound));
   } else {
      memset(gVisited, 0, sizeof(gVisited));
      memset(gFound, 0, sizeof(gFound));
   }
   visit(startArea);
   equip_weapon_visual(&inv);
   static Menu menu;
   static CharMenu cmenu;                               // B: Skills, Magic, Items, Map
   static float shoutReady;                             // seconds until R works again
   static int itemsFromChar;                            // the inventory was opened from the Character Menu
   static float lungeT, hitKick, swingBuffer;           // a power attack's step, a blow's jolt, a chained swing
   memset(&menu, 0, sizeof(menu));
   PadUi ui;
   memset(&ui, 0, sizeof(ui));
   ui.page = ui.back = PAGE_MAP;
   ui.zoom = 2;
   ui.pressed = -1;
   ui.confirmLoad = -1;
   ui.wmSel = -1;
   ui.mirror = gPadMirror;
   OSTime start = OSGetSystemTime(), last = start;
   FrameStats stats = {30.0f, 0.0f, 0.0f, 0.0f, NULL};
   const char *frameWhy = NULL; // what the frame did that might be slow
   float up[3] = {0.0f, 1.0f, 0.0f};
   float camRoll = 0.0f; // the head laid sideways on the block
   int result = 0;
   const char *notice = world.actorProblem;
   OSTime noticeUntil = notice ? start + OSSecondsToTicks(6) : 0;
   static char noticeText[128];
   float mapCentre[3] = {0, 0, 0};
   int mapZoom = -1, mapArea = -1;
   float tileFeet[2] = {player.feet[0], player.feet[2]}, tileDir[2] = {0.0f, 0.0f}; // which way the player walks
   uint32_t mapAge = 1000;
   float hours = resumed ? save.hours : opening ? 8.0f : 9.0f; // the day starts mid-morning
   const float drawDistance = settings_draw_distance();
   const float fov = settings_fov();
   const int maxLights = settings_light_count();
   static Conversation conv;
   memset(&conv, 0, sizeof(conv));
   static Speech ambient; // NPCs speaking on their own (greetings, combat)
   memset(&ambient, 0, sizeof(ambient));
   ambient.info = -1;
   float chatter = 10.0f;
   int talkStickHeld = 0;
   float leftHand[3] = {0, 0, 0};
   Marker marker = {0, {0, 0, 0}};
   float banner = 3.5f;           // the area's name, shown on arrival
   float sinceSave = 0.0f;
   // The quests' requests being shown: the race menu, a choice; the camera turning to look.
   int raceSel = 6, sexSel = 0, faceSel = 0, choiceSel = 0, pendingAutosave = 0, wasSeated = 0, stickHeldQ = 0;
   int preview = -1; // the race menu's preset character on show
   // The player's body for third person (sd:/wiiu/mudcrab/player3p/<preset>.bin): the race
   // menu's preset they chose, loaded the first time the view goes behind them.
   static Actors body;
   static uint32_t bodyFor; // the preset loaded (0: none)
   static int bodyMissing;  // tried, and not packed
   static int bodyFresh;    // just loaded: its armour is put on again
   float lastSeatYaw = 0.0f, lookTimer = 0.0f;
   static AiJob ai;
   static SceneJob scene;

   while (WHBProcIsRunning()) {
      OSTime now = OSGetSystemTime();
      float dt = (float)OSTicksToMicroseconds(now - last) / 1.0e6f;
      float frameMs = dt * 1000.0f;
      float seconds = (float)OSTicksToMilliseconds(now - start) / 1000.0f;
      last = now;
      if (dt > 0.1f) dt = 0.1f;
      if (dt > 0.0f) stats.fps = stats.fps * 0.95f + (1.0f / dt) * 0.05f;
      {
         // The slowest frame (before the 0.1 s clamp), kept for five seconds on the GamePad.
         float ms = frameMs;
         stats.worstAge += dt;
         if (ms > stats.worstMs || stats.worstAge > 5.0f) {
            stats.worstMs = ms;
            stats.worstWhy = frameWhy; // set while the frame that just ended was running
            stats.worstAge = 0.0f;
         }
         frameWhy = NULL;
      }
      if (music_update()) frameWhy = "music track";

      VPADStatus pad;
      read_pad(&pad);
      VPADTouchData touch;
      VPADGetTPCalibratedPointEx(VPAD_CHAN_0, VPAD_TP_854X480, &touch, &pad.tpNormal);
      int inMenu = menu.kind != MENU_CLOSED;
      int inChar = cmenu.mode != CM_CLOSED;
      int talking = conv.active;
      if (talking && ui.page != PAGE_TALK) {
         ui.back = ui.page;
         ui.page = PAGE_TALK;
      } else if (!talking && ui.page == PAGE_TALK) {
         ui.page = ui.back == PAGE_TALK ? PAGE_MAP : ui.back;
      }
      int doorsOff = ui.page == PAGE_CONFIRM || ui.page == PAGE_PAUSE || talking || inMenu || inChar, door = -1;
      DlgWorld dworld = {settings_fixed_hour() >= 0 ? settings_fixed_hour() : hours, me.weaponOut};
      int dead = me.deadTime > 0.0f;

      // The inventory and barter screens take the controls while they are open.
      int pressed = -1, menuClosed = 0;
      if (inChar) {
         // The Character Menu: B backs out a level at a time; Items opens the inventory.
         int pick = charmenu_update(&cmenu, &pad, &touch, &gLoadout, dt);
         if (cmenu.mode == CM_CLOSED) {
            menuClosed = 1;
            if (ui.page == PAGE_WORLD) ui.page = PAGE_MAP;
         }
         if (cmenu.mode == CM_MAP && gWorldMapReady && ui.page != PAGE_WORLD) ui.page = PAGE_WORLD; // tap a place to travel
         if (cmenu.mode == CM_TWEEN && ui.page == PAGE_WORLD) ui.page = PAGE_MAP;
         if (pick == CM_PICK_ITEMS) {
            menu_open_inventory(&menu);
            inMenu = 1;
            menuClosed = 0;
            itemsFromChar = 1;
         }
         // The GamePad's world map still answers taps under the map screen.
         if (cmenu.mode == CM_MAP) {
            pressed = pad_ui_input(&ui, &(VPADStatus){.tpNormal = pad.tpNormal}, &touch, 0);
            if (pressed == BTN_FAST_TRAVEL) cmenu.mode = CM_CLOSED; // off on the journey
         }
      } else if (inMenu) {
         MenuResult mr;
         if (!menu_update(&menu, &pad, &touch, &inv, &world.shops, dt, &mr)) {
            inMenu = 0;
            menuClosed = 1; // B or MINUS closed it: they mean nothing else this frame
            conv.wantsTrade = 0;
            if (itemsFromChar && (pad.trigger & VPAD_BUTTON_B)) { // back to the compass it came from
               charmenu_open(&cmenu);
               cmenu.sel = 2;
               inChar = 1;
            }
            itemsFromChar = 0;
         }
         apply_item(&me, mr.used);
         if (mr.equipChanged) equip_weapon_visual(&inv);
      } else {
         pressed = pad_ui_input(&ui, &pad, &touch, conv.menu ? conv.optionCount : 0);
      }
      // Both sticks clicked together: the developer menu.
      int bothSticks = (pad.hold & VPAD_BUTTON_STICK_L) && (pad.hold & VPAD_BUTTON_STICK_R) &&
                       (pad.trigger & (VPAD_BUTTON_STICK_L | VPAD_BUTTON_STICK_R));
      if (bothSticks && !inMenu && !inChar && ui.page != PAGE_TALK) {
         ui.page = ui.page == PAGE_DEV ? PAGE_MAP : PAGE_DEV;
         sfx_play("ui_ok", NULL, 0.7f);
      }
      int travelTo = -1, wantSave = -1;
      float travelAt[3] = {0, 0, 0};
      int travelHasAt = 0;
      int onWorldMap = gWorldMapReady && gAreas[world.area].world == gWorldMapWorld && !area_is_interior(world.area);
      // The pause menu's rows: some are the System page's own actions.
      if (pressed >= BTN_P0 && pressed <= BTN_P6) {
         int row = pressed - BTN_P0;
         Page from = ui.pauseFrom == PAGE_PAUSE || ui.pauseFrom == PAGE_CONFIRM || ui.pauseFrom == PAGE_TALK ? PAGE_MAP : ui.pauseFrom;
         pressed = -1;
         sfx_play("ui_ok", NULL, 0.6f);
         if (row == PAUSE_RESUME) {
            ui.page = from;
         } else if (row == PAUSE_SAVE) {
            if (quests_can_save()) {
               wantSave = SAVE_MANUAL;
            } else {
               snprintf(noticeText, sizeof(noticeText), "You can't save right now.");
               notice = noticeText;
               noticeUntil = now + OSSecondsToTicks(2);
            }
         } else if (row == PAUSE_LOAD) {
            int pick = run_load_list(sd);
            if (pick >= 0) {
               snprintf(gNextLoad, sizeof(gNextLoad), "%s", save_path_of(pick));
               result = 2; // load it
               goto leave;
            }
         } else if (row == PAUSE_WAIT) {
            ui.page = from;
            pressed = BTN_WAIT;
         } else if (row == PAUSE_SETTINGS) {
            run_options(sd);
         } else if (row == PAUSE_CONTROLS) {
            ui.pauseView = 1;
         } else if (row == PAUSE_QUIT) {
            pressed = BTN_MENU;
         }
      }
      switch (pressed) {
      case BTN_MAP:
         if (ui.mapWorld && gWorldMapReady) {
            if (ui.page != PAGE_WORLD) wm_open(&ui, player.feet, onWorldMap);
         } else {
            ui.page = PAGE_MAP;
         }
         break;
      case BTN_SYSTEM: ui.page = PAGE_SYSTEM; break;
      case BTN_DEV0: case BTN_DEV1: case BTN_DEV2: case BTN_DEV3:
      case BTN_DEV4: case BTN_DEV5: case BTN_DEV6: case BTN_DEV7: {
         int d = pressed - BTN_DEV0;
         const char *said = NULL;
         if (d == DEV_GOD) {
            gDevGod = !gDevGod;
            said = gDevGod ? "God mode on" : "God mode off";
         } else if (d == DEV_SKIP) {
            quests_dev_skip_step();
            said = "Skipped the quest's current step";
         } else if (d == DEV_STAGE) {
            said = quests_dev_next_stage() ? "On to the quest's next part" : "No further part to skip to";
         } else if (d == DEV_COMPLETE) {
            said = quests_dev_complete() ? "Jumping to the quest's ending" : "No quest to complete";
         } else if (d == DEV_GOTO) {
            int list[16], n = journal_list(list, 16);
            float t[3];
            int found = 0;
            for (int k = 0; k < n && !found; k++) found = journal_target(list[k], t);
            if (found) {
               float at[3] = {t[0], t[1] + 2.0f, t[2]};
               player_spawn(&player, &world.terrain, &world.objects, at, player.yaw);
               said = "At the quest marker";
            } else {
               said = "No quest marker to go to";
            }
         } else if (d == DEV_GOLD) {
            inv.gold += 1000;
            said = "+1000 gold";
         } else if (d == DEV_DISCOVER) {
            for (int i = 0; i < gPoiCount; i++) find_poi(i);
            said = "Every place discovered";
         } else if (d == DEV_FLY) {
            player.flying = !player.flying;
            player.fallSpeed = 0.0f;
            said = player.flying ? "Flying (ZR / ZL: up / down)" : "Walking again";
         }
         if (said) {
            snprintf(noticeText, sizeof(noticeText), "%s", said);
            notice = noticeText;
            noticeUntil = now + OSSecondsToTicks(2);
         }
         sfx_play("ui_ok", NULL, 0.6f);
         break;
      }
      case BTN_MIRROR: ui.mirror = gPadMirror = 1; sfx_play("ui_ok", NULL, 0.6f); break;
      case BTN_UNMIRROR: ui.mirror = gPadMirror = 0; ui.page = PAGE_SYSTEM; break;
      case BTN_BACK:
         if (ui.page == PAGE_PAUSE) ui.pauseView = 0;
         else ui.page = PAGE_SYSTEM;
         break;
      case BTN_WORLD:
         if (ui.page == PAGE_WORLD) {
            ui.page = PAGE_MAP;
            ui.mapWorld = 0;
         } else if (gWorldMapReady) {
            wm_open(&ui, player.feet, onWorldMap);
         }
         break;
      case BTN_FAST_TRAVEL:
         if (quests_no_travel()) {
            snprintf(noticeText, sizeof(noticeText), "You can't fast travel right now.");
            notice = noticeText;
            noticeUntil = now + OSSecondsToTicks(3);
         } else if (poi_can_travel(ui.wmSel)) {
            const Poi *p = &gPois[ui.wmSel];
            travelTo = p->area;
            travelAt[0] = p->pos[0];
            travelAt[1] = p->pos[1] + 3.0f; // stand on the ground there (not a roof above it)
            travelAt[2] = p->pos[2];
            travelHasAt = 1;
            find_poi(ui.wmSel);
            // Skyrim's carriage time: an hour or two, more for the far side of the map.
            float far = hypotf(p->pos[0] - player.feet[0], p->pos[2] - player.feet[2]);
            float h = 1.0f + fminf(far / 1500.0f, 1.0f) * 5.0f;
            if (hours + h >= 24.0f) gDay++;
            hours = fmodf(hours + h, 24.0f);
            ui.wmSel = -1;
         }
         break;
      case BTN_JOURNAL: ui.page = PAGE_JOURNAL; break;
      case BTN_TAB_QUESTS: ui.journalTab = 0; sfx_play("ui_move", NULL, 0.6f); break;
      case BTN_TAB_STATS: ui.journalTab = 1; sfx_play("ui_move", NULL, 0.6f); break;
      case BTN_QUEST0: case BTN_QUEST1: case BTN_QUEST2: case BTN_QUEST3:
      case BTN_QUEST4: case BTN_QUEST5: case BTN_QUEST6: case BTN_QUEST7:
         if (ui.journalTab != 0) break;
         ui.journalSel = pressed - BTN_QUEST0;
         sfx_play("ui_move", NULL, 0.6f);
         break;
      case BTN_SHOW_ON_MAP: {
         int list[16], n = journal_list(list, 16);
         float t[3];
         if (ui.journalTab == 0 && n > 0 && journal_target(list[ui.journalSel < n ? ui.journalSel : 0], t)) {
            marker = (Marker){1, {t[0], t[1], t[2]}};
            ui.page = PAGE_MAP;
            sfx_play("ui_ok", NULL, 0.7f);
         }
         break;
      }
      case BTN_CONTROLS: ui.page = PAGE_CONTROLS; break;
      case BTN_SAVE:
         saver_flush();
         scan_saves(sd);
         ui.page = PAGE_SAVE;
         break;
      case BTN_LOAD:
         saver_flush();
         scan_saves(sd);
         gSlotFirst = 0;
         ui.page = PAGE_LOAD;
         break;
      case BTN_NEW_SAVE: wantSave = SAVE_MANUAL; break;
      case BTN_QUICK_SAVE: wantSave = SAVE_QUICK; break;
      case BTN_SLOT_UP: gSlotFirst = gSlotFirst > SLOT_BUTTONS ? gSlotFirst - SLOT_BUTTONS : 0; break;
      case BTN_SLOT_DOWN: if (gSlotFirst + SLOT_BUTTONS < gSaveCount) gSlotFirst += SLOT_BUTTONS; break;
      case PRESS_CHARMENU:
         if (gPlay.bound || gPlay.scene) {
            snprintf(noticeText, sizeof(noticeText), "You can't do that right now.");
            notice = noticeText;
            noticeUntil = now + OSSecondsToTicks(2);
         } else if (!talking && !dead) {
            charmenu_open(&cmenu);
            inChar = 1;
            sfx_play("ui_ok", NULL, 0.6f);
         }
         break;
      case BTN_ITEMS:
         if (gPlay.bound || gPlay.scene) {
            snprintf(noticeText, sizeof(noticeText), "You can't do that right now.");
            notice = noticeText;
            noticeUntil = now + OSSecondsToTicks(2);
         } else if (!talking && !dead) {
            menu_open_inventory(&menu);
            inMenu = 1;
         }
         break;
      case BTN_WAIT: {
         int danger = 0;
         for (uint32_t i = 0; i < world.actors.actorCount; i++) danger |= world.actors.actors[i].hostile;
         if (quests_no_travel()) snprintf(noticeText, sizeof(noticeText), "You can't wait right now.");
         else if (danger) snprintf(noticeText, sizeof(noticeText), "You cannot wait with enemies nearby.");
         else {
            if (hours + 1.0f >= 24.0f) gDay++;
            hours = fmodf(hours + 1.0f, 24.0f);
            me.health = me.magicka = me.stamina = me.max;
            int h = (int)hours;
            char date[64];
            skyrim_date(gDay, date, sizeof(date));
            snprintf(noticeText, sizeof(noticeText), "%d:%02d %s, %s", h % 12 ? h % 12 : 12, (int)((hours - h) * 60.0f), h < 12 ? "AM" : "PM", date);
         }
         notice = noticeText;
         noticeUntil = now + OSSecondsToTicks(3);
         break;
      }
      case BTN_MENU: ui.page = PAGE_CONFIRM; ui.confirmYes = 0; ui.confirmLoad = -1; break;
      case BTN_ZOOM_IN: // closer; from the world map's closest, back to the area's own
         if (ui.page == PAGE_WORLD) {
            if (ui.wmZoom < WORLD_ZOOMS - 1) {
               ui.wmZoom++;
               wm_clamp(&ui);
            } else {
               ui.page = PAGE_MAP;
               ui.mapWorld = 0;
               ui.zoom = ZOOM_LEVELS - 1;
            }
         } else {
            if (ui.zoom > 0) ui.zoom--;
            ui.page = PAGE_MAP;
         }
         break;
      case BTN_ZOOM_OUT: // further; past the area's widest, the world map
         if (ui.page == PAGE_WORLD) {
            if (ui.wmZoom > 0) {
               ui.wmZoom--;
               wm_clamp(&ui);
            }
         } else if (ui.page == PAGE_MAP && ui.zoom == ZOOM_LEVELS - 1 && gWorldMapReady) {
            wm_open(&ui, player.feet, onWorldMap);
            ui.wmZoom = WORLD_ZOOMS - 1;
            wm_clamp(&ui);
         } else {
            if (ui.zoom < ZOOM_LEVELS - 1) ui.zoom++;
            ui.page = PAGE_MAP;
         }
         break;
      case BTN_YES:
         if (ui.confirmLoad >= 0 && ui.confirmLoad < gSaveCount) {
            snprintf(gNextLoad, sizeof(gNextLoad), "%s", gSaves[ui.confirmLoad].path);
            result = 2; // load it
         } else {
            result = 1;
         }
         goto leave;
      case BTN_NO:
         ui.page = ui.confirmLoad >= 0 ? PAGE_LOAD : PAGE_SYSTEM;
         ui.confirmLoad = -1;
         break;
      default:
         if (pressed >= BTN_SLOT0 && pressed < BTN_SLOT0 + SLOT_BUTTONS && gSlotFirst + (pressed - BTN_SLOT0) < gSaveCount) {
            ui.confirmLoad = gSlotFirst + (pressed - BTN_SLOT0);
            ui.confirmYes = 0;
            ui.page = PAGE_CONFIRM;
         }
         break;
      }
      int paused = ui.page == PAGE_CONFIRM || ui.page == PAGE_PAUSE || inMenu || inChar || menuClosed;

      // The quests run first, while the other cores are idle: their scripts move people, carts
      // and doors, and ask things of the game (below).
      int raceMenu = gPlay.wantRaceMenu, choiceMenu = gPlay.wantChoice && !raceMenu;
      int questMenu = raceMenu || choiceMenu;
      float questHurt = 0.0f;
      if (quests_loaded()) {
         float pl[4] = {player.feet[0], player.feet[1], player.feet[2], player.yaw};
         float burn = quests_update(&world.actors, &world.objects, &world.terrain, gAreas[world.area].prefix, pl, dead, paused ? 0.0f : dt);
         if (!dead && !paused) questHurt = burn;
         if (quests_speaking()) {
            ambient.info = -1; // the scene's line takes the voice
            if (talking) {
               conv.speech.info = -1;
               conv.active = 0;
               talking = 0;
            }
         }
      }
      if (!paused) objects_doors_update(&world.objects, dt);
      {
         // Townsfolk come and go with the hour (before the other cores start on the people).
         static int dayArea = -1;
         float eye[3], view[3] = {sinf(player.yaw), 0.0f, -cosf(player.yaw)};
         player_eye(&player, eye);
         float clock = settings_fixed_hour() >= 0.0f ? settings_fixed_hour() : hours;
         if (!paused || dayArea != world.area) actors_schedule(&world.actors, &world.terrain, &world.objects, clock, eye, view, dayArea != world.area);
         dayArea = world.area;
      }
      {
         float ear[3];
         player_eye(&player, ear);
         sfx_listener(ear, player.yaw);
         for (int k = 0; k < gPlay.soundCount; k++) sfx_play(gPlay.sounds[k].name, gPlay.sounds[k].at, gPlay.sounds[k].volume);
         gPlay.soundCount = 0;
      }

      // What the scripts asked for.
      int questGo = -1;
      if (gPlay.wantArea) {
         int a = area_by_prefix(gPlay.areaPrefix);
         if (a == world.area) {
            player_spawn(&player, &world.terrain, &world.objects, gPlay.areaAt, gPlay.areaAt[3]);
            gPlay.wantArea = 0;
         } else if (a >= 0 && area_packed(sd, a)) {
            questGo = a;
         } else if (now > noticeUntil) {
            snprintf(noticeText, sizeof(noticeText), "The quest needs an area that was not packed: run wiiu-pack again");
            notice = noticeText;
            noticeUntil = now + OSSecondsToTicks(4);
         }
      }
      if (gPlay.wantPut) {
         player_spawn(&player, &world.terrain, &world.objects, gPlay.putAt, gPlay.putAt[3]);
         gPlay.wantPut = 0;
      }
      if (gPlay.wantClearInventory) {
         inv_clear(&inv);
         equip_weapon_visual(&inv);
         gPlay.wantClearInventory = 0;
      }
      if (gPlay.gives) {
         for (int g = 0; g < gPlay.gives; g++) {
            int item = item_by_form(gPlay.give[g]);
            if (item < 0) continue;
            inv_add(&inv, item, gPlay.giveCount[g] ? gPlay.giveCount[g] : 1);
            for (int e = 0; gPlay.giveEquip[g] && e < inv.count; e++)
               if (inv.entries[e].item == item) {
                  if (!inv.entries[e].equipped) inv_toggle_equip(&inv, e);
                  break;
               }
         }
         gPlay.gives = 0;
         equip_weapon_visual(&inv);
      }
      if (gPlay.wantMusic) {
         gPlay.wantMusic = 0;
         questMusic = gPlay.music == 1 ? -1 : gPlay.music == 0 ? MUSIC_SILENT : gPlay.music == 2 ? MUSIC_TOWN : gPlay.music == 4 ? MUSIC_CART : MUSIC_COMBAT;
         music_set_mode(questMusic >= 0 ? (MusicMode)questMusic : area_music(world.area));
      }
      if (gPlay.wantAutosave) {
         pendingAutosave = 1;
         gPlay.wantAutosave = 0;
      }
      static float lookAt[3];
      if (gPlay.look) {
         memcpy(lookAt, gPlay.lookAt, sizeof(lookAt));
         lookTimer = 1.6f;
         gPlay.look = 0;
      }
      // The race menu and the scripts' choices take the sticks while they are up.
      if (questMenu && !paused) {
         int upKey = pad.trigger & (VPAD_BUTTON_UP | VPAD_STICK_L_EMULATION_UP);
         int downKey = pad.trigger & (VPAD_BUTTON_DOWN | VPAD_STICK_L_EMULATION_DOWN);
         int leftKey = pad.trigger & (VPAD_BUTTON_LEFT | VPAD_STICK_L_EMULATION_LEFT);
         int rightKey = pad.trigger & (VPAD_BUTTON_RIGHT | VPAD_STICK_L_EMULATION_RIGHT);
         if (!upKey && !downKey && !leftKey && !rightKey && !stickHeldQ) {
            upKey = pad.leftStick.y > 0.6f;
            downKey = pad.leftStick.y < -0.6f;
            leftKey = pad.leftStick.x < -0.6f;
            rightKey = pad.leftStick.x > 0.6f;
         }
         stickHeldQ = fabsf(pad.leftStick.y) > 0.4f || fabsf(pad.leftStick.x) > 0.4f;
         if (raceMenu) {
            if (upKey) raceSel = (raceSel + 9) % 10;
            if (downKey) raceSel = (raceSel + 1) % 10;
            if (leftKey) faceSel = (faceSel + 2) % 3;
            if (rightKey) faceSel = (faceSel + 1) % 3;
            if (pad.trigger & (VPAD_BUTTON_X | VPAD_BUTTON_Y)) sexSel = !sexSel;
            if (pad.trigger & VPAD_BUTTON_A) {
               quests_race_chosen(raceSel, sexSel);
               gPlay.face = faceSel;
            }
         } else if (gPlay.choiceCount > 0) {
            if (upKey) choiceSel = (choiceSel + gPlay.choiceCount - 1) % gPlay.choiceCount;
            if (downKey) choiceSel = (choiceSel + 1) % gPlay.choiceCount;
            if (pad.trigger & VPAD_BUTTON_A) {
               quests_choice_made(choiceSel);
               choiceSel = 0;
            }
         }
      }
      // What the player may do: in a scene only look around; bound, only walk.
      int questCtl = gPlay.control && !gPlay.seated && !gPlay.kneel && !questMenu;
      int questFight = questCtl && !gPlay.walkOnly && !gPlay.bound;
      if (gPlay.bound) me.weaponOut = 0;

      // Saving: from the GamePad, D-pad up (quicksave), and the autosaves.
      if (wantSave >= 0 || pendingAutosave || (sinceSave > 300.0f && !paused)) {
         int can = !dead && !talking && !questMenu && quests_can_save();
         int kind = wantSave >= 0 ? wantSave : SAVE_AUTO;
         if (can) {
            SaveState st = {world.area, player.feet, player.yaw, hours, me.health, played, &inv};
            write_save_kind(sd, kind, &st, kind == SAVE_MANUAL);
            if (kind == SAVE_MANUAL) scan_saves(sd);
            if (wantSave >= 0) {
               snprintf(noticeText, sizeof(noticeText), kind == SAVE_QUICK ? "Quicksaving..." : "Game saved.");
               notice = noticeText;
               noticeUntil = now + OSSecondsToTicks(2);
            }
            pendingAutosave = 0;
            sinceSave = 0.0f;
            frameWhy = "save";
         } else if (wantSave >= 0) {
            snprintf(noticeText, sizeof(noticeText), "You can't save right now.");
            notice = noticeText;
            noticeUntil = now + OSSecondsToTicks(2);
         } else if (!pendingAutosave) {
            sinceSave = 240.0f; // the timed autosave: try again in a minute
         }
      }
      if (!paused) played += dt;
      gJournalHours = hours;
      gJournalPlayed = played;
      gJournalGold = inv.gold;
      // Places on the map are found by coming near them, as in Skyrim.
      static int discoverTick;
      if (!dead && !area_is_interior(world.area) && (++discoverTick & 15) == 0) {
         int myWorld = gAreas[world.area].world;
         for (int i = 0; i < gPoiCount; i++) {
            if (poi_found(i) || !poi_in_world(i, myWorld)) continue;
            float dx = gPois[i].pos[0] - player.feet[0], dz = gPois[i].pos[2] - player.feet[2];
            if (dx * dx + dz * dz > 30.0f * 30.0f) continue;
            find_poi(i);
            if (quests_loaded() && gPlay.bannerTime <= 0.0f) {
               snprintf(gPlay.banner, sizeof(gPlay.banner), "%s", gPois[i].name);
               snprintf(gPlay.bannerSub, sizeof(gPlay.bannerSub), "Discovered");
               gPlay.bannerTime = 4.0f;
            } else {
               snprintf(noticeText, sizeof(noticeText), "Discovered: %s", gPois[i].name);
               notice = noticeText;
               noticeUntil = now + OSSecondsToTicks(3);
            }
            sfx_play("ui_ok", NULL, 0.6f);
         }
      }

      float cam[3];
      player_eye(&player, cam);
      float halfH = kZoom[ui.zoom], halfW = halfH * MAP_W / MAP_H;
      if (ui.mapTapped) {
         // A marker where the map was tapped (tapping it again clears it).
         float p[3] = {cam[0] + (ui.mapTouch[0] - MAP_W * 0.5f) / (MAP_W * 0.5f) * halfW, 0.0f,
                       cam[2] + (ui.mapTouch[1] - MAP_H * 0.5f) / (MAP_H * 0.5f) * halfH};
         if (marker.set && hypotf(p[0] - marker.pos[0], p[2] - marker.pos[2]) < halfH * 0.06f) marker.set = 0;
         else marker = (Marker){1, {p[0], p[1], p[2]}};
      }

      float look[3] = {sinf(player.yaw) * cosf(player.pitch), sinf(player.pitch), -cosf(player.yaw) * cosf(player.pitch)};

      // What the crosshair is on: someone to talk to, or someone fallen to search.
      int target = -1, lootTarget = -1;
      if (!paused && !talking && !dead && !player.flying && !questMenu && !gPlay.scene && !quests_speaking()) {
         int t = actors_pick(&world.actors, cam, look, 3.6f); // across a shop counter
         if (t >= 0) {
            const Actor *ac = &world.actors.actors[t];
            if (ac->scripted && ac->state != ST_DEAD) {
               // Busy with the quest (leading the way, in a cart): no chatting now.
            } else if (ac->state == ST_DEAD) {
               if (world.shops.loaded && (uint32_t)t < world.shops.count && !world.shops.shops[t].looted) lootTarget = t;
            } else if (!ac->hostile && ac->state != ST_FLEE && ac->state != ST_COWER) {
               target = t;
            }
         }
      }

      // Through a door, across a region's edge, or travelling from the GamePad: load the
      // other area.
      // Someone under the crosshair comes first: A talks to them (or searches them) rather than
      // going out of the door behind them.
      // Doors that swing open (Helgen's keep, gates, houses) come before the doors to other areas.
      int lootThing = -1;
      if (!paused && !talking && !dead && !questMenu && !gPlay.scene && target < 0 && lootTarget < 0)
         lootThing = loot_at(&world, cam, look, 2.6f);
      if (lootThing >= 0 && world.loot.entries[lootThing].container && world.loot.entries[lootThing].taken) lootThing = -1;
      int leverThing = -1;
      if (!paused && !talking && !dead && !questMenu && !gPlay.scene && target < 0 && lootTarget < 0 && lootThing < 0)
         leverThing = lever_at(&world, cam, look, 2.8f);
      int openDoor = -1;
      if (!doorsOff && !questMenu && questCtl && target < 0 && lootTarget < 0 && lootThing < 0 && leverThing < 0)
         openDoor = objects_door_at(&world.objects, player.feet, look, 2.4f);
      if (!doorsOff && !questMenu && target < 0 && lootTarget < 0 && lootThing < 0 && leverThing < 0 && openDoor < 0) door = nearby_door(&world, &player, look);
      int doorUse = !paused && !talking && !dead && door >= 0 && (pad.trigger & VPAD_BUTTON_A);
      if (!paused && !talking && !dead && openDoor >= 0 && (pad.trigger & VPAD_BUTTON_A)) {
         ObjOpenDoor *od = &world.objects.openDoors[openDoor];
         const float *where = world.objects.instances[od->instance].centre;
         if (objects_door_is_open(&world.objects, openDoor)) {
            objects_door_set(&world.objects, openDoor, 0);
            sfx_play("door_close", where, 1.0f);
         } else if (!od->locked) {
            objects_door_open_from(&world.objects, openDoor, player.feet);
            sfx_play(od->leaves ? "gate_open" : "door_open", where, 1.0f);
         } else {
            // Locked: the key opens it; a lockpick gets through the easier locks.
            int key = od->key ? item_by_form(od->key) : -1;
            int pick = item_by_form(0x0000000A);
            if (key >= 0 && inv_count(&inv, key) > 0) {
               objects_door_open_from(&world.objects, openDoor, player.feet);
               sfx_play("door_open", where, 1.0f);
               snprintf(noticeText, sizeof(noticeText), "Opened with %s", item_name(key));
            } else if (od->lock <= 50 && pick >= 0 && inv_count(&inv, pick) > 0) {
               objects_door_open_from(&world.objects, openDoor, player.feet);
               sfx_play("door_open", where, 1.0f);
               int broke = (rand() % 100) < (int)od->lock; // the harder the lock, the likelier a pick snaps
               if (broke) inv_remove(&inv, pick, 1);
               snprintf(noticeText, sizeof(noticeText), broke ? "You pick the lock (a lockpick broke)." : "You pick the lock.");
            } else if (od->lock >= 255) {
               snprintf(noticeText, sizeof(noticeText), "This door is locked. It needs a key.");
            } else {
               snprintf(noticeText, sizeof(noticeText), od->lock > 50 ? "This lock is beyond you without the key." : "Locked. You have no lockpicks.");
            }
            notice = noticeText;
            noticeUntil = now + OSSecondsToTicks(3);
         }
      }
      int walkTo = -1;
      // Nearing a region's edge: the next region is read in the background, then taken over
      // without a loading screen when the player crosses into it.
      gfx_pump(6, vgfx_frame_number()); // the loader's textures, a few a frame
      if (!dead && gAreas[world.area].hasCore) {
         // The full map: whichever tile the player is heading into is read in the background.
         const AreaInfo *ar = &gAreas[world.area];
         float x = player.feet[0], z = player.feet[2];
         float mx = x - tileFeet[0], mz = z - tileFeet[1];
         tileFeet[0] = x;
         tileFeet[1] = z;
         if (mx * mx + mz * mz < 25.0f) { // walking, not put somewhere new
            tileDir[0] = tileDir[0] * 0.97f + mx;
            tileDir[1] = tileDir[1] * 0.97f + mz;
         }
         float len = sqrtf(tileDir[0] * tileDir[0] + tileDir[1] * tileDir[1]), dx, dz;
         if (len > 0.05f) {
            dx = tileDir[0] / len;
            dz = tileDir[1] / len;
         } else { // standing still: where they look
            dx = sinf(player.yaw);
            dz = -cosf(player.yaw);
         }
         float out = core_outside(world.area, x, z);
         int here = out > 0.0f ? tile_at(ar->world, x, z) : world.area;
         int ahead = tile_at(ar->world, x + dx * TILE_LOOKAHEAD, z + dz * TILE_LOOKAHEAD);
         int want = here >= 0 && here != world.area ? here : ahead >= 0 && ahead != world.area ? ahead : -1;
         // Walking on is not fast travel: only a scene that holds the player (the cart, the
         // block) keeps them where they are.
         int held = gPlay.scene || gPlay.bound || gPlay.seated || gPlay.kneel || quests_hold_area();
         if (held) want = -1;
         static int toldFailed = -1;
         if (gSpareState == SPARE_FAILED && gSpareArea >= 0 && toldFailed != gSpareArea) {
            toldFailed = gSpareArea;
            snprintf(noticeText, sizeof(noticeText), "Could not read %s ahead: %s", gAreas[gSpareArea].name, gSpareError ? gSpareError : "?");
            notice = noticeText;
            noticeUntil = now + OSSecondsToTicks(8);
         }
         if (want >= 0 && want != gSpareArea && gSpareState != SPARE_LOADING) {
            spare_drop();
            if (area_packed(sd, want)) spare_start(sd, want);
         } else if (want < 0 && out < -TILE_LOOKAHEAD && gSpareState != SPARE_LOADING && gSpareState != SPARE_NONE) {
            spare_drop(); // back in the middle of this one
         }
         if (here >= 0 && here != world.area && !paused && !talking && !held) {
            if (out > TILE_SWAP && gSpareArea == here && gSpareState == SPARE_READY) walkTo = here;
            else if (out > TILE_FORCE) walkTo = here; // the land is about to run out: wait for it
         }
      } else if (!dead && area_is_region(world.area)) {
         const float *b = gAreas[world.area].bounds;
         float x = player.feet[0], z = player.feet[2];
         float margin = fminf(fminf(x - b[0], b[2] - x), fminf(z - b[1], b[3] - z));
         int ahead = margin < PRELOAD_EDGE && !quests_no_travel() ? region_ahead(world.area, x, z) : -1;
         if (ahead >= 0 && gSpareArea != ahead && gSpareState != SPARE_LOADING) {
            spare_drop();
            if (area_packed(sd, ahead)) spare_start(sd, ahead);
         } else if (ahead < 0 && margin > PRELOAD_EDGE + 60.0f && gSpareState != SPARE_LOADING && gSpareState != SPARE_NONE) {
            spare_drop(); // turned back: no need to hold it
         }
         if (!paused && !talking && !quests_no_travel() && margin < REGION_EDGE) walkTo = region_at(world.area, x, z);
      }
      // Across the edge with the next region read and its textures sent: change over at once.
      if (walkTo >= 0 && walkTo == gSpareArea && gSpareState != SPARE_NONE && questGo < 0 && !doorUse && travelTo < 0) {
         spare_join();
         if (gSpareState == SPARE_READY) {
            while (gfx_pump(64, vgfx_frame_number())) {} // anything still queued
            speech_stop(&ambient);
            World old = world;
            world = gSpare;
            memset(&gSpare, 0, sizeof(gSpare));
            gSpareState = SPARE_NONE;
            gSpareArea = -1;
            carry_people(&old.actors, &world.actors);
            int sameName = strcmp(gAreas[old.area].name, gAreas[world.area].name) == 0;
            free_area(&old);
            *error = finish_area(&world);
            if (*error) return 0;
            if (world.actorProblem) {
               notice = world.actorProblem;
               noticeUntil = OSGetSystemTime() + OSSecondsToTicks(6);
            }
            music_set_mode(questMusic >= 0 ? (MusicMode)questMusic : area_music(world.area));
            visit(world.area);
            // The same spot in the new region's ground.
            float keep[3] = {player.feet[0], player.feet[1], player.feet[2]};
            float keepYaw = player.yaw, keepPitch = player.pitch;
            player_spawn(&player, &world.terrain, &world.objects, keep, keepYaw);
            player.pitch = keepPitch;
            mapArea = -1;
            memset(&conv, 0, sizeof(conv));
            talking = 0;
            banner = sameName ? 0.0f : 3.0f; // a new hold's name; the next tile of the same, nothing
            tileFeet[0] = player.feet[0];
            tileFeet[1] = player.feet[2];
            if (quests_loaded()) quests_area_loaded(&world.actors, &world.objects, gAreas[world.area].prefix);
            last = OSGetSystemTime();
            frameWhy = NULL;
            continue;
         }
         spare_drop(); // it failed: the ordinary way below
      }
      if (travelTo == world.area) { // somewhere else in this area: just go there
         if (travelHasAt) {
            float yaw = player.yaw;
            player_spawn(&player, &world.terrain, &world.objects, travelAt, yaw);
            tileFeet[0] = player.feet[0];
            tileFeet[1] = player.feet[2];
         }
         ui.page = PAGE_MAP;
         ui.mapWorld = 0;
         travelTo = -1;
      }
      if (doorUse || travelTo >= 0 || walkTo >= 0 || questGo >= 0) {
         int target = questGo >= 0 ? questGo : walkTo >= 0 ? walkTo : travelTo >= 0 ? travelTo : (int)world.objects.doors[door].target;
         if (questGo >= 0) { // the script's own move overrides whatever else happened this frame
            doorUse = 0;
            walkTo = travelTo = -1;
         }
         ObjDoor d = {0};
         if (doorUse) d = world.objects.doors[door];
         float keep[3] = {player.feet[0], player.feet[1], player.feet[2]};
         float keepYaw = player.yaw;
         if (!area_packed(sd, target)) {
            snprintf(noticeText, sizeof(noticeText), "%s was not packed: run wiiu-pack again", target < gAreaCount ? gAreas[target].name : "That place");
            notice = noticeText;
            noticeUntil = now + OSSecondsToTicks(4);
         } else {
            char status[96];
            if (walkTo >= 0) snprintf(status, sizeof(status), "Travelling on to %s", gAreas[target].name);
            else if (area_is_interior(target)) snprintf(status, sizeof(status), "Entering %s", gAreas[target].name);
            else snprintf(status, sizeof(status), "Heading to %s", gAreas[target].name);
            speech_stop(&ambient);
            int fromArea = world.area;
            spare_drop_ex(1);
            free_area(&world);
            *error = load_area(&world, sd, target, status);
            if (*error) return 0;
            music_set_mode(questMusic >= 0 ? (MusicMode)questMusic : area_music(target));
            visit(target);
            if (questGo >= 0) {
               player_spawn(&player, &world.terrain, &world.objects, gPlay.areaAt, gPlay.areaAt[3]);
               gPlay.wantArea = 0;
            } else if (walkTo >= 0) player_spawn(&player, &world.terrain, &world.objects, keep, keepYaw); // same spot, new region
            else if (doorUse) player_spawn(&player, &world.terrain, &world.objects, d.arrival, d.arrivalYaw);
            else if (travelHasAt) player_spawn(&player, &world.terrain, &world.objects, travelAt, keepYaw);
            else player_spawn(&player, &world.terrain, &world.objects, world.terrain.spawn, world.terrain.spawnYaw);
            if (world.actorProblem) {
               notice = world.actorProblem;
               noticeUntil = OSGetSystemTime() + OSSecondsToTicks(6);
            }
            ui.page = PAGE_MAP;
            mapArea = -1;
            memset(&conv, 0, sizeof(conv));
            banner = walkTo >= 0 ? (strcmp(gAreas[fromArea].name, gAreas[target].name) ? 3.0f : 0.0f) : 3.5f;
            tileFeet[0] = player.feet[0];
            tileFeet[1] = player.feet[2];
            if (quests_loaded()) quests_area_loaded(&world.actors, &world.objects, gAreas[world.area].prefix);
            if (quests_can_save() && walkTo < 0) { // Skyrim autosaves through every door
               SaveState st = {world.area, player.feet, player.yaw, hours, me.health, played, &inv};
               write_save_kind(sd, SAVE_AUTO, &st, 0);
               sinceSave = 0.0f;
            }
            last = OSGetSystemTime();
            frameWhy = NULL;
            continue;
         }
      }

      // The conversation takes the buttons while it lasts.
      if (talking && !paused) {
         Actor *ac = &world.actors.actors[conv.actor];
         if (conv.wantsTrade) {
            conv.wantsTrade = 0;
            menu_open_barter(&menu, conv.actor, dialogue_name(&world.dialogue, conv.actor));
            inMenu = 1;
            paused = 1;
         } else if (conv.menu) {
            int upKey = pad.trigger & (VPAD_BUTTON_UP | VPAD_STICK_L_EMULATION_UP);
            int downKey = pad.trigger & (VPAD_BUTTON_DOWN | VPAD_STICK_L_EMULATION_DOWN);
            if (!upKey && !downKey && !talkStickHeld) {
               upKey = pad.leftStick.y > 0.6f;
               downKey = pad.leftStick.y < -0.6f;
            }
            talkStickHeld = fabsf(pad.leftStick.y) > 0.4f;
            if (upKey) conv.selected = (conv.selected + conv.optionCount - 1) % conv.optionCount;
            if (downKey) conv.selected = (conv.selected + 1) % conv.optionCount;
            if (pad.trigger & VPAD_BUTTON_A) conversation_choose(&world.dialogue, &conv, conv.selected, ac, &dworld);
            else if (pad.trigger & VPAD_BUTTON_B) conversation_choose(&world.dialogue, &conv, conv.optionCount - 1, ac, &dworld);
            else if (pressed >= BTN_OPTION0) conversation_choose(&world.dialogue, &conv, pressed - BTN_OPTION0, ac, &dworld);
         } else if (pad.trigger & (VPAD_BUTTON_A | VPAD_BUTTON_B)) {
            // Skip ahead to the next line.
            speech_stop(&conv.speech);
            conv.speech.info = -1;
         }
         if (!inMenu) {
            float head[3];
            actors_head(&world.actors, conv.actor, head);
            if (!conversation_update(&world.dialogue, &conv, ac, &dworld, dt, settings_voice_volume())) talking = 0;
            // Turn to face them.
            float want = atan2f(head[0] - cam[0], -(head[2] - cam[2]));
            float d = remainderf(want - player.yaw, 6.2831853f);
            player.yaw += d * fminf(1.0f, dt * 6.0f);
         }
      } else if (!paused && !dead && target >= 0 && (pad.trigger & VPAD_BUTTON_A)) {
         if (world.dialogue.loaded) {
            speech_stop(&ambient);
            conv.canTrade = shop_open(&world.shops, target, dworld.hour);
            conversation_start(&world.dialogue, &conv, target, &world.actors.actors[target], &dworld);
            talking = 1;
         } else if (shop_open(&world.shops, target, dworld.hour)) {
            menu_open_barter(&menu, target, "");
            inMenu = paused = 1;
         }
      } else if (!paused && !dead && leverThing >= 0 && (pad.trigger & VPAD_BUTTON_A)) {
         LootLever *lv = &world.loot.levers[leverThing];
         sfx_play("door_open", world.objects.instances[lv->instance].centre, 0.7f);
         pull_lever(&world, lv, player.feet);
         loot_mark_taken(lv->reference);
      } else if (!paused && !dead && lootThing >= 0 && (pad.trigger & VPAD_BUTTON_A)) {
         // Search a chest (take everything in it), or pick up what lies there.
         LootEntry *e = &world.loot.entries[lootThing];
         char list[96] = "";
         int kinds = 0;
         for (uint32_t k = 0; k < e->itemCount; k++) {
            uint32_t item = world.loot.items[e->firstItem + k * 2], n = world.loot.items[e->firstItem + k * 2 + 1];
            if (item == 0xFFFFFFFFu || n == 0) continue;
            inv_add(&inv, (int)item, n);
            if (kinds < 2) {
               char one[48];
               snprintf(one, sizeof(one), n > 1 ? "%s%s (%u)" : "%s%s", kinds ? ", " : "", item_name((int)item), (unsigned)n);
               strncat(list, one, sizeof(list) - strlen(list) - 1);
            }
            kinds++;
         }
         inv.gold += e->gold;
         e->taken = 1;
         loot_mark_taken(e->reference);
         if (!e->container && e->instance >= 0) objects_set_flags(&world.objects, e->instance, OBJ_GONE);
         sfx_play(e->container ? "ui_ok" : "ui_move", NULL, 0.8f);
         if (kinds == 0 && e->gold == 0) snprintf(noticeText, sizeof(noticeText), "%s: empty", e->name);
         else if (kinds == 0) snprintf(noticeText, sizeof(noticeText), "Took %u gold", (unsigned)e->gold);
         else if (kinds > 2) snprintf(noticeText, sizeof(noticeText), "Took %s and %d more%s", list, kinds - 2, e->gold ? ", and gold" : "");
         else if (e->gold) snprintf(noticeText, sizeof(noticeText), "Took %s and %u gold", list, (unsigned)e->gold);
         else snprintf(noticeText, sizeof(noticeText), "Took %s", list);
         notice = noticeText;
         noticeUntil = now + OSSecondsToTicks(3);
      } else if (!paused && !dead && lootTarget >= 0 && (pad.trigger & VPAD_BUTTON_A)) {
         // Search the fallen: their weapon and purse.
         Shop *sh = &world.shops.shops[lootTarget];
         sh->looted = 1;
         int took = 0;
         char what[96] = "";
         if (sh->dropWeapon >= 0) {
            inv_add(&inv, sh->dropWeapon, 1);
            snprintf(what, sizeof(what), "%s", item_name(sh->dropWeapon));
            took = 1;
         }
         if (sh->dropGold) inv.gold += sh->dropGold;
         if (took) snprintf(noticeText, sizeof(noticeText), "Took %s and %u gold", what, (unsigned)sh->dropGold);
         else snprintf(noticeText, sizeof(noticeText), "Took %u gold", (unsigned)sh->dropGold);
         notice = noticeText;
         noticeUntil = now + OSSecondsToTicks(3);
      }

      // The D-pad, as Skyrim's favourites: up steps the left hand through the spells (Flames,
      // Frostbite, Sparks, Healing, then empty, which blocks); the Magic screen (B) picks one
      // straight away. Down, left and right are quick potions.
      if (!paused && !dead && !talking && !questMenu && (pad.trigger & VPAD_BUTTON_UP)) {
         gLoadout.leftSpell = gLoadout.leftSpell + 1 >= SPELL_COUNT ? -1 : gLoadout.leftSpell + 1;
         if (gLoadout.leftSpell >= 0) snprintf(noticeText, sizeof(noticeText), "Left hand: %s (ZL to cast)", kSpells[gLoadout.leftSpell].name);
         else snprintf(noticeText, sizeof(noticeText), "Left hand: empty (ZL to block)");
         notice = noticeText;
         noticeUntil = now + OSSecondsToTicks(2);
         sfx_play("ui_ok", NULL, 0.5f);
      }
      // R: the shout chosen on the Magic screen, once it has recharged.
      if (shoutReady > 0.0f && !paused) shoutReady -= dt;
      if (!paused && !dead && !talking && !questMenu && !gPlay.bound && !gPlay.scene && !player.flying && (pad.trigger & VPAD_BUTTON_R)) {
         if (shoutReady > 0.0f) {
            snprintf(noticeText, sizeof(noticeText), "%s recharges in %d s", kShouts[gLoadout.shout].name, (int)ceilf(shoutReady));
            notice = noticeText;
            noticeUntil = now + OSSecondsToTicks(2);
            sfx_play("shout_fail", NULL, 0.6f);
         } else {
            float eye[3], dir[3];
            player_eye(&player, eye);
            dir[0] = sinf(player.yaw) * cosf(player.pitch);
            dir[1] = sinf(player.pitch);
            dir[2] = -cosf(player.yaw) * cosf(player.pitch);
            float dealt = settings_damage_dealt();
            switch (gLoadout.shout) {
            case SHOUT_FORCE: // Fus Ro Dah: thrown back off their feet
               actors_shove(&world.actors, eye, dir, 10.0f, 0.8f, 16.0f, 10.0f * dealt);
               sfx_play("shout_force", NULL, 1.0f);
               hitKick = 0.3f;
               break;
            case SHOUT_FIRE:
               actors_cone(&world.actors, eye, dir, 8.0f, 0.82f, 30.0f * dealt, DMG_FIRE);
               shout_breath(FIRE_FLAME, eye, dir, 48);
               sfx_play(sfx_has("shout_fire") ? "shout_fire" : "flames", NULL, 1.0f);
               break;
            case SHOUT_FROST:
               actors_cone(&world.actors, eye, dir, 8.0f, 0.82f, 25.0f * dealt, DMG_FROST);
               shout_breath(FIRE_FROST, eye, dir, 48);
               sfx_play(sfx_has("shout_frost") ? "shout_frost" : "flames", NULL, 1.0f);
               break;
            }
            shoutReady = kShouts[gLoadout.shout].cooldown;
         }
      }
      // Clicking a stick: the left sneaks, the right swaps first and third person. Both together
      // open the developer menu, so each acts when it is let go, if the other was not pressed.
      static int sneaking, thirdPerson, stickCombo;
      if ((pad.hold & VPAD_BUTTON_STICK_L) && (pad.hold & VPAD_BUTTON_STICK_R)) stickCombo = 1;
      if (!paused && !dead && !talking && (pad.release & VPAD_BUTTON_STICK_L) && !stickCombo && !gPlay.scene) sneaking = !sneaking;
      if (!paused && !dead && !talking && (pad.release & VPAD_BUTTON_STICK_R) && !stickCombo) thirdPerson = !thirdPerson;
      if (!(pad.hold & (VPAD_BUTTON_STICK_L | VPAD_BUTTON_STICK_R))) stickCombo = 0;
      if (gPlay.scene || gPlay.bound || player.flying) sneaking = 0;
      if (!paused && !dead && !talking && !questMenu && !gPlay.bound) {
         int what = (pad.trigger & VPAD_BUTTON_DOWN) ? RESTORE_HEALTH : (pad.trigger & VPAD_BUTTON_LEFT) ? RESTORE_MAGICKA
                    : (pad.trigger & VPAD_BUTTON_RIGHT) ? RESTORE_STAMINA : 0;
         if (what) {
            int used = quick_drink(&inv, what);
            static const char *names[] = {"", "health", "magicka", "stamina"};
            if (used >= 0) {
               apply_item(&me, used);
               snprintf(noticeText, sizeof(noticeText), "%s", item_name(used));
            } else {
               snprintf(noticeText, sizeof(noticeText), "You have nothing to restore your %s.", names[what]);
            }
            notice = noticeText;
            noticeUntil = now + OSSecondsToTicks(2);
         }
      }

      // Moving and looking.
      // Fighting's carry-overs from frame to frame: a power attack's step forward, the view's
      // jolt when a blow lands, and a swing pressed for during the last one (it follows on).
      PlayerInput in = {0};
      if (!paused && !dead && !questMenu) {
         float look_speed = settings_look_speed();
         float ly = pad.rightStick.y * (settings_invert_look() ? -1.0f : 1.0f);
         int canSprint = me.stamina > 1.0f && !gPlay.walkOnly;
         int canMove = !talking && questCtl;
         int canLook = !gPlay.kneel && lookTimer <= 0.0f;
         PlayerInput live = {
            canMove ? pad.leftStick.x : 0.0f, canMove ? pad.leftStick.y : 0.0f, canLook ? pad.rightStick.x * look_speed : 0.0f,
            canLook ? ly * look_speed : 0.0f,
            canMove && canSprint && (pad.hold & VPAD_BUTTON_L) != 0,
            canMove && (pad.trigger & VPAD_BUTTON_X) != 0,
            player.flying && (pad.hold & VPAD_BUTTON_ZR) != 0, player.flying && (pad.hold & VPAD_BUTTON_ZL) != 0,
            0,
            sneaking,
         };
         in = live;
         if (in.sprint && (fabsf(in.moveX) + fabsf(in.moveY)) > 0.2f) sneaking = 0; // sprinting stands up
         if (lungeT > 0.0f && canMove) {
            in.moveY = fmaxf(in.moveY, 0.85f); // the power attack's lunge
            in.moveX *= 0.3f;
         }
      }
      if (!paused) lungeT = fmaxf(0.0f, lungeT - dt);
      // The game walking the player (the opening, up to the block): along the navmesh to the
      // spot, at a walk; the player can still look about.
      static float autoPath[24][3];
      static int autoCount, autoAt, autoWas;
      static float autoLeft, autoStall;
      if (gPlay.autoWalk && !gPlay.autoArrived && !paused && !dead) {
         // Stuck (someone or something in the way) for long: there, as Skyrim would put them.
         float left = hypotf(gPlay.autoAt[0] - player.feet[0], gPlay.autoAt[2] - player.feet[2]);
         if (!autoWas || left < autoLeft - 0.05f) {
            autoLeft = left;
            autoStall = 0.0f;
         } else if ((autoStall += dt) > 2.0f) {
            player_spawn(&player, &world.terrain, &world.objects, gPlay.autoAt, player.yaw);
            autoStall = 0.0f;
         }
         if (!autoWas) {
            autoCount = world.nav.loaded ? navmesh_path(&world.nav, player.feet, gPlay.autoAt, &autoPath[0][0], 24) : 0;
            if (autoCount <= 0) {
               memcpy(autoPath[0], gPlay.autoAt, 12);
               autoCount = 1;
            }
            autoAt = 0;
         }
         while (autoAt < autoCount - 1 && hypotf(autoPath[autoAt][0] - player.feet[0], autoPath[autoAt][2] - player.feet[2]) < 0.4f) autoAt++;
         float dx = autoPath[autoAt][0] - player.feet[0], dz = autoPath[autoAt][2] - player.feet[2], d = hypotf(dx, dz);
         if (autoAt >= autoCount - 1 && d < 0.35f) {
            gPlay.autoArrived = 1;
            // Turn to face the way the scene wants.
            float eye[3];
            player_eye(&player, eye);
            lookAt[0] = eye[0] + sinf(gPlay.autoAt[3]) * 6.0f;
            lookAt[1] = eye[1] - 0.3f;
            lookAt[2] = eye[2] - cosf(gPlay.autoAt[3]) * 6.0f;
            lookTimer = 0.9f;
         } else if (d > 1e-3f) {
            // Stick input that walks that way whatever way the player looks (a walking pace).
            float fx = sinf(player.yaw), fz = -cosf(player.yaw), pace = 0.5f * fminf(1.0f, d / 0.6f + 0.3f);
            in.moveY = (dx * fx + dz * fz) / d * pace;
            in.moveX = (dx * -fz + dz * fx) / d * pace;
            in.sprint = in.jump = 0;
            // The body turns that way too, gently, unless the player is looking about.
            if (fabsf(pad.rightStick.x) < 0.2f && lookTimer <= 0.0f)
               player.yaw += remainderf(atan2f(dx, -dz) - player.yaw, 6.2831853f) * fminf(1.0f, dt * 2.5f);
         }
      }
      autoWas = gPlay.autoWalk && !gPlay.autoArrived;
      float stepFrom[3] = {player.feet[0], player.feet[1], player.feet[2]};
      player_update(&player, &in, &world.terrain, &world.objects, paused ? 0.0f : dt);
      // Footsteps, as Skyrim plays the player's: its own sets for the ground underfoot (earth,
      // grass, stone, wood), the pace (walk, run, sprint) and, in armour, the armoured ones.
      {
         static float stride;
         static int foot;
         float moved = hypotf(player.feet[0] - stepFrom[0], player.feet[2] - stepFrom[2]);
         if (player.onGround && !player.flying && !paused && moved > 0.001f && moved < 2.0f) {
            stride += moved;
            float push = hypotf(in.moveX, in.moveY);
            int gait = in.sprint ? 2 : (push < 0.55f || gPlay.walkOnly || gPlay.bound) ? 0 : 1; // walk, run, sprint
            static const float every[3] = {1.05f, 1.4f, 1.95f};
            if (stride >= every[gait]) {
               stride = 0.0f;
               foot ^= 1;
               const char *ground;
               float land = terrain_height(&world.terrain, player.feet[0], player.feet[2]);
               if (world.terrain.interior) {
                  // Houses, inns and halls have wooden floors; keeps, caves, barrows and mines are stone.
                  const AreaInfo *ar = &gAreas[world.area];
                  char low[64];
                  size_t k = 0;
                  for (; ar->name[k] && k < sizeof(low) - 1; k++) low[k] = (char)tolower((unsigned char)ar->name[k]);
                  low[k] = 0;
                  static const char *woody[] = {"house", "inn", "hall", "farm", "manor", "shack", "hut", "trader", "store", "home",
                                                "lodge", "cabin", "mill", "tavern", "longhouse", "shop", "hearth", "mare", "bee and barb"};
                  ground = "stone";
                  for (size_t w = 0; w < sizeof(woody) / sizeof(woody[0]); w++)
                     if (strstr(low, woody[w])) ground = "wood";
                  if (!strcmp(ar->music, "inn")) ground = "wood";
                  if (strstr(low, "keep") || strstr(low, "palace") || strstr(low, "cave") || strstr(low, "barrow")) ground = "stone";
               } else if (isnan(land) || player.feet[1] > land + 0.1f) {
                  ground = "stone"; // on rocks, steps and walls outdoors
               } else {
                  ground = grass_cover(&world.terrain, &world.objects, player.feet[0], player.feet[2]) > 0.5f ? "grass" : "dirt";
               }
               static const char *paces[3] = {"walk", "run", "sprint"};
               char kind[32];
               snprintf(kind, sizeof(kind), "fst_%s_%s%s", ground, paces[gait], gait > 0 && inv_armour(&inv) > 0.5f ? "_a" : "");
               if (!sfx_has(kind)) snprintf(kind, sizeof(kind), "fst_%s_%s", ground, paces[gait]);
               if (!sfx_has(kind)) snprintf(kind, sizeof(kind), "fst_dirt_%s", paces[gait]);
               static const float loud[3] = {0.32f, 0.42f, 0.52f};
               sfx_play(kind, NULL, loud[gait] * (foot ? 1.0f : 0.92f) * (in.sneak ? 0.45f : 1.0f));
            }
         } else if (moved <= 0.001f) {
            stride = 0.8f; // the first step comes soon after setting off
         }
      }
      // In the cart: the seat carries the player along (looking around, turning with the cart).
      static float kneelAt[4];
      static int wasKneeling;
      if (gPlay.seated) {
         if (!wasSeated) {
            player.yaw = gPlay.seatYaw;
            player.pitch = -0.08f;
         } else {
            player.yaw += remainderf(gPlay.seatYaw - lastSeatYaw, 6.2831853f);
         }
         float rel = remainderf(player.yaw - gPlay.seatYaw, 6.2831853f);
         if (rel > 1.9f) player.yaw = gPlay.seatYaw + 1.9f;
         if (rel < -1.9f) player.yaw = gPlay.seatYaw - 1.9f;
         lastSeatYaw = gPlay.seatYaw;
         // The seat gives the eye; the feet are an eye's height below it.
         player.feet[0] = gPlay.seatPos[0];
         player.feet[1] = gPlay.seatPos[1] - 1.75f;
         player.feet[2] = gPlay.seatPos[2];
         player.fallSpeed = 0.0f;
         player.onGround = 1;
         player.flying = 0;
      } else if (gPlay.kneel) {
         // At the block, through the prisoner's own eyes: the head laid on its side on the
         // block, looking up past the headsman at the sky (as Skyrim shows it).
         memcpy(kneelAt, gPlay.kneelAt, sizeof(kneelAt));
         player.feet[0] = kneelAt[0];
         player.feet[1] = kneelAt[1] + 0.62f - 1.75f; // the eye just above the block
         player.feet[2] = kneelAt[2];
         player.fallSpeed = 0.0f;
         player.flying = 0;
         if (lookTimer <= 0.0f && !gPlay.look) {
            player.yaw += remainderf(kneelAt[3] - player.yaw, 6.2831853f) * fminf(1.0f, dt * 3.0f);
            player.pitch += (0.32f - player.pitch) * fminf(1.0f, dt * 3.0f);
         }
      } else if (wasKneeling) {
         player_spawn(&player, &world.terrain, &world.objects, kneelAt, player.yaw); // back on their feet
      }
      // A leap the scene helps with (out through Helgen's broken tower wall onto the inn):
      // jump near the gap (or walk into it) and the arc carries the player down to the far side.
      static float leapT = -1.0f, leapStart[3];
      if (gPlay.leap && leapT < 0.0f && !paused && !dead && questCtl && !gPlay.seated && !gPlay.kneel) {
         float d = hypotf(player.feet[0] - gPlay.leapFrom[0], player.feet[2] - gPlay.leapFrom[2]);
         int jumped = (pad.trigger & VPAD_BUTTON_X) != 0 || !player.onGround;
         if (d < gPlay.leapRadius && fabsf(player.feet[1] - gPlay.leapFrom[1]) < 2.5f && (jumped || d < 0.5f)) {
            leapT = 0.0f;
            memcpy(leapStart, player.feet, sizeof(leapStart));
            sfx_play("fst_dirt_sprint", player.feet, 0.8f);
         }
      }
      if (leapT >= 0.0f) {
         if (!paused) leapT += dt / 1.1f;
         float u = fminf(leapT, 1.0f);
         player.feet[0] = leapStart[0] + (gPlay.leapTo[0] - leapStart[0]) * u;
         player.feet[2] = leapStart[2] + (gPlay.leapTo[2] - leapStart[2]) * u;
         player.feet[1] = leapStart[1] + (gPlay.leapTo[1] - leapStart[1]) * u + 4.0f * 1.2f * u * (1.0f - u);
         player.fallSpeed = 0.0f;
         player.onGround = 0;
         float want = atan2f(gPlay.leapTo[0] - leapStart[0], -(gPlay.leapTo[2] - leapStart[2]));
         player.yaw += remainderf(want - player.yaw, 6.2831853f) * fminf(1.0f, dt * 4.0f);
         player.viewY = player.feet[1];
         if (leapT >= 1.0f) {
            player_spawn(&player, &world.terrain, &world.objects, gPlay.leapTo, player.yaw);
            sfx_play("fst_stone_sprint", player.feet, 1.0f);
            gPlay.shake = fmaxf(gPlay.shake, 0.35f);
            gPlay.shakeTime = fmaxf(gPlay.shakeTime, 0.3f);
            leapT = -1.0f;
            gPlay.leap = 0;
         }
      }
      if (gPlay.seated || gPlay.kneel) player.viewY = player.feet[1]; // placed by the scene: no easing
      wasSeated = gPlay.seated;
      wasKneeling = gPlay.kneel;
      if (lookTimer > 0.0f && !paused) {
         // The scene turns the player's head towards something (the headsman, the dragon).
         float eye[3];
         player_eye(&player, eye);
         float dx = lookAt[0] - eye[0], dy = lookAt[1] - eye[1], dz = lookAt[2] - eye[2];
         float wantYaw = atan2f(dx, -dz), wantPitch = atan2f(dy, sqrtf(dx * dx + dz * dz) + 1e-3f);
         float k = fminf(1.0f, dt * 4.0f);
         player.yaw += remainderf(wantYaw - player.yaw, 6.2831853f) * k;
         player.pitch += (fmaxf(-1.2f, fminf(1.2f, wantPitch)) - player.pitch) * k;
         lookTimer -= dt;
      }
      player_eye(&player, cam);
      look[0] = sinf(player.yaw) * cosf(player.pitch);
      look[1] = sinf(player.pitch);
      look[2] = -cosf(player.yaw) * cosf(player.pitch);

      // Fighting.
      float dealt = settings_damage_dealt();
      int casting = 0;
      if (!paused && !dead && !talking && !player.flying && questFight) {
         if (pad.trigger & VPAD_BUTTON_Y) me.weaponOut = !me.weaponOut; // Y: ready / sheathe
         int zr = (pad.hold & VPAD_BUTTON_ZR) != 0;
         if (zr && !me.weaponOut) me.weaponOut = 1;
         if (zr) {
            me.zrHeld += dt;
            if (!me.zrDown) me.zrHeld = 0.0f;
            // Held long enough: a power attack, if there is stamina for it.
            if (me.zrDown && me.zrHeld >= POWER_HOLD && !me.powerQueued && !fpview_blocking()) {
               me.powerQueued = 1;
               if (me.stamina >= POWER_STAMINA * 0.5f && fpview_attack(1)) {
                  sfx_play("swing_heavy", NULL, 0.9f);
                  me.stamina = fmaxf(0.0f, me.stamina - POWER_STAMINA);
                  me.sinceTired = 0.0f;
                  lungeT = 0.28f; // Skyrim's power attacks step into the blow
                  actors_player_swings(&world.actors, cam, 1);
                  swingBuffer = 0.0f;
               } else if (me.stamina < POWER_STAMINA * 0.5f) {
                  me.flashS = 1.0f; // as in Skyrim: too tired, an ordinary swing instead
                  if (fpview_attack(0)) actors_player_swings(&world.actors, cam, 0);
               }
            }
         } else if (me.zrDown) {
            if (!me.powerQueued) {
               if (fpview_blocking()) {
                  // Attack with the guard up: a bash. Knocks them back and off balance.
                  if (me.stamina >= 8.0f) {
                     me.stamina -= 12.0f;
                     if (me.stamina < 0.0f) me.stamina = 0.0f;
                     me.sinceTired = 0.0f;
                     fpview_block_hit();
                     sfx_play("swing", NULL, 0.5f);
                     int v = actors_melee(&world.actors, cam, look, WEAPON_REACH * 0.8f, weapon_damage(&inv) * 0.25f * dealt, DMG_POWER);
                     if (v >= 0) {
                        sfx_play("block_hit", world.actors.actors[v].pos, 1.0f);
                        hitKick = 0.16f;
                     }
                  } else {
                     me.flashS = 1.0f;
                  }
               } else if (fpview_attack(0)) {
                  sfx_play("swing", NULL, 0.6f); // a tap: a quick swing
                  actors_player_swings(&world.actors, cam, 0);
               } else {
                  swingBuffer = 0.45f; // mid-swing: the next one follows straight on
               }
            }
            me.powerQueued = 0;
         }
         me.zrDown = zr;
         // A swing asked for during the last: chained as soon as the arm can.
         if (swingBuffer > 0.0f) {
            swingBuffer -= dt;
            if (!zr && fpview_attack(0)) {
               sfx_play("swing", NULL, 0.6f);
               actors_player_swings(&world.actors, cam, 0);
               swingBuffer = 0.0f;
            }
         }
         int power;
         if (fpview_swing_lands(&power)) {
            float dmg = weapon_damage(&inv) * SWING_SKILL * (power ? POWER_FACTOR : 1.0f) * dealt;
            int v = actors_melee(&world.actors, cam, look, WEAPON_REACH, dmg, power ? DMG_POWER : 0);
            if (v >= 0) {
               // The blow lands: its sound, and a jolt through the view (more for a power attack).
               int blocked = actors_melee_result() == 2;
               sfx_play(blocked ? "block_hit" : "hit_flesh", world.actors.actors[v].pos, power ? 1.0f : 0.8f);
               hitKick = blocked ? 0.1f : power ? 0.24f : 0.13f;
               if (blocked) fpview_recoil();
            }
         }
         // ZL is the left hand: a spell in it casts (Flames to begin with, as in Skyrim's
         // opening); an empty one blocks. The spell is chosen on the Magic screen (B).
         const Spell *spell = gLoadout.leftSpell >= 0 ? &kSpells[gLoadout.leftSpell] : NULL;
         fpview_block(!spell && (pad.hold & VPAD_BUTTON_ZL) != 0 && me.weaponOut);
         int wantCast = spell && (pad.hold & VPAD_BUTTON_ZL) != 0;
         if ((pad.trigger & VPAD_BUTTON_ZL) && !me.weaponOut) me.weaponOut = 1;
         if (wantCast && !me.weaponOut) me.weaponOut = 1;
         if (wantCast && me.magicka < 1.0f) {
            wantCast = 0;
            me.flashM = 1.0f;
         }
         casting = fpview_cast(wantCast);
         if (casting && spell) {
            me.magicka = fmaxf(0.0f, me.magicka - spell->cost * dt);
            me.sinceCast = 0.0f;
            static const char *const sound[4] = {"flames", "frost_cast", "shock_cast", "heal_cast"};
            static float roar;
            if ((roar -= dt) <= 0.0f) { // the spell's rush, again while it lasts
               sfx_play(sfx_has(sound[spell->element]) ? sound[spell->element] : "flames", NULL, 0.7f);
               roar = 0.9f;
            }
            switch (spell->element) {
            case FIRE_HEAL: // Healing: the caster
               me.health = fminf(me.max, me.health + spell->power * dt);
               break;
            case FIRE_FROST: actors_cone(&world.actors, cam, look, spell->range, 0.9f, spell->power * dealt * dt, DMG_FROST); break;
            case FIRE_SHOCK: actors_cone(&world.actors, cam, look, spell->range, 0.94f, spell->power * dealt * dt, DMG_SHOCK); break;
            default: actors_cone(&world.actors, cam, look, spell->range, 0.9f, spell->power * dealt * dt, DMG_FIRE); break;
            }
         }
         if (casting && spell && spell->element == FIRE_FLAME) {
            // Flames burn cobwebs out of doorways.
            for (uint32_t i = 0; i < world.loot.count; i++) {
               LootEntry *e = &world.loot.entries[i];
               if (!e->web || e->taken || e->instance < 0) continue;
               const ObjInstance *in = &world.objects.instances[e->instance];
               float c[3] = {in->centre[0] - cam[0], in->centre[1] - cam[1], in->centre[2] - cam[2]};
               float d = sqrtf(c[0] * c[0] + c[1] * c[1] + c[2] * c[2]);
               if (d - in->radius > spell->range) continue;
               float t = c[0] * look[0] + c[1] * look[1] + c[2] * look[2];
               float off2 = d * d - t * t;
               if (t < 0.0f || off2 > (in->radius + 0.5f) * (in->radius + 0.5f)) continue;
               e->taken = 1;
               loot_mark_taken(e->reference);
               objects_set_flags(&world.objects, e->instance, OBJ_GONE);
               sfx_play("fire_burst", in->centre, 1.0f);
            }
         }
      } else {
         fpview_cast(0);
         fpview_block(0);
      }
      if (in.sprint && (fabsf(in.moveX) + fabsf(in.moveY)) > 0.2f) {
         me.stamina = fmaxf(0.0f, me.stamina - SPRINT_STAMINA * dt);
         me.sinceTired = 0.0f;
      }
      float speed = (fabsf(in.moveX) + fabsf(in.moveY)) > 0.2f ? (in.sprint ? 2.0f : fminf(1.0f, hypotf(in.moveX, in.moveY)) * 1.4f) : 0.0f;
      fpview_update(paused ? 0.0f : dt, player.flying ? 0.0f : speed, in.sprint);

      // The view and its light (needed before the other cores start on the scene).
      float fixedHour = settings_fixed_hour();
      float hourNow = fixedHour >= 0.0f ? fixedHour : hours;
      int indoors = world.terrain.interior;
      world.objects.fullDetail = indoors; // indoors: Skyrim's own models only (no simplified ones popping)
      SkyState sky;
      Lighting light;
      memset(&light, 0, sizeof(light));
      outdoor_light(hourNow, &sky, &light);
      if (indoors) indoor_light(&light);
      light.exposure = settings_exposure() + (indoors ? 0.12f : 0.0f);
      light.fogEnd = indoors ? 260.0f : drawDistance;
      light.fogStart = indoors ? 90.0f : drawDistance * 0.3f;
      // Outdoors in Tamriel (or a city on its land) the rest of Skyrim stands on the horizon:
      // the haze can lift much further out.
      int horizon = !indoors && distant_ready() && gAreaCount > 0 &&
                    (gAreas[world.area].world == gAreas[0].world || strcmp(gAreas[world.area].kind, "city") == 0);
      if (horizon) {
         light.fogEnd = drawDistance * 2.5f;
         light.fogStart = drawDistance * 0.45f;
      }
      // The race menu: the chosen preset stands where the player is, the camera before them.
      {
         int want = -1;
         if (gPlay.wantRaceMenu) {
            for (int k = 0; k < 3 && want < 0; k++)
               want = actors_find(&world.actors, 0xFD000000u | ((uint32_t)raceSel << 8) | ((uint32_t)sexSel << 4) | (uint32_t)((faceSel + k) % 3));
         }
         if (preview >= 0 && preview != want) actors_show(&world.actors, preview, 0);
         preview = want;
         if (want >= 0) {
            float at[3] = {player.feet[0], player.feet[1], player.feet[2]};
            actors_put(&world.actors, want, at, player.yaw, &world.terrain, &world.objects); // facing the camera
            actors_show(&world.actors, want, 1);
            float fx = sinf(player.yaw), fz = -cosf(player.yaw);
            float faceY = player.feet[1] + 1.62f;
            cam[0] = at[0] + fx * 1.35f;
            cam[1] = faceY + 0.05f;
            cam[2] = at[2] + fz * 1.35f;
            look[0] = -fx;
            look[1] = -0.05f;
            look[2] = -fz;
         }
      }
      // Third person: the camera over the player's shoulder, their body (the race menu's preset
      // they chose) walking, running and fighting with Skyrim's animations. Scenes that put the
      // player somewhere (the cart, the block, the race menu) stay in first person.
      int behind = thirdPerson && preview < 0 && !gPlay.seated && !gPlay.kneel && !gPlay.wantRaceMenu && !dead && !player.flying;
      if (behind) {
         uint32_t want = 0xFD000000u | ((uint32_t)(gPlay.race >= 0 && gPlay.race < 10 ? gPlay.race : 6) << 8) | ((uint32_t)(gPlay.female ? 1 : 0) << 4) |
                         (uint32_t)(gPlay.face >= 0 && gPlay.face < 3 ? gPlay.face : 0);
         if (bodyFor != want && !bodyMissing) {
            actors_free(&body);
            bodyFor = 0;
            for (int k = 0; k < 3 && !body.loaded; k++) {
               char file[64];
               snprintf(file, sizeof(file), "player3p/%08X.bin", (unsigned)((want & ~0xFu) | (((want & 0xFu) + (uint32_t)k) % 3)));
               actors_load(&body, sd, file, NULL, NULL);
               if (body.loaded && body.actorCount < 1) actors_free(&body);
            }
            if (body.loaded) {
               bodyFor = want;
               actors_show(&body, 0, 1);
               bodyFresh = 1;
            } else {
               bodyMissing = 1;
               snprintf(noticeText, sizeof(noticeText), "Third person needs the new pack: run the packer again");
               notice = noticeText;
               noticeUntil = now + OSSecondsToTicks(3);
            }
         }
      }
      if (behind && body.loaded) {
         // The body: where the player stands, facing the way they look, its clip by what they do.
         static float lastFeet[3], swingWas;
         float moved = hypotf(player.feet[0] - lastFeet[0], player.feet[2] - lastFeet[2]);
         float pace = !paused && dt > 0.0f ? moved / dt : 0.0f;
         memcpy(lastFeet, player.feet, sizeof(lastFeet));
         if (pace > 30.0f) pace = 0.0f; // a teleport
         int slot = me.weaponOut ? AN_COMBAT_IDLE : AN_IDLE, restart = 0;
         if (pace > 7.5f) slot = AN_RUN;
         else if (pace > 0.5f) slot = me.weaponOut ? AN_COMBAT_WALK : AN_WALK;
         if (fpview_blocking()) slot = AN_BLOCK;
         int swinging = fpview_swinging();
         if (swinging) {
            slot = lungeT > 0.0f || me.zrHeld >= POWER_HOLD ? AN_POWER : AN_ATTACK;
            restart = !swingWas;
         }
         swingWas = (float)swinging;
         float at[3] = {player.feet[0], player.feet[1], player.feet[2]};
         actors_drive(&body, 0, at, player.yaw, slot, restart, paused ? 0.0f : dt);
         // What they wear: the armour on, the body under it.
         worn_update(sd, &body, &inv, gPlay.race >= 0 && gPlay.race < 10 ? gPlay.race : 6, gPlay.female, bodyFresh);
         bodyFresh = 0;
         // The camera: behind and a little to the right of the head, pulled in short of walls.
         float fx = sinf(player.yaw), fz = -cosf(player.yaw);
         float head[3] = {player.feet[0], player.viewY + 1.55f - player.crouch * 0.5f, player.feet[2]};
         float side[3] = {-fz, 0.0f, fx};
         float want[3];
         const float back = 2.9f;
         for (int k = 0; k < 3; k++) want[k] = head[k] - look[k] * back + side[k] * 0.55f;
         want[1] += 0.25f;
         float reach = 1.0f;
         for (int step = 1; step <= 12; step++) {
            float t = (float)step / 12.0f, p[3], push[3] = {0, 0, 0};
            for (int k = 0; k < 3; k++) p[k] = head[k] + (want[k] - head[k]) * t;
            objects_push_sphere(&world.objects, p, 0.28f, push);
            float land = terrain_height(&world.terrain, p[0], p[2]);
            if (push[0] * push[0] + push[1] * push[1] + push[2] * push[2] > 1e-4f || (!isnan(land) && p[1] < land + 0.3f)) {
               reach = (float)(step - 1) / 12.0f;
               break;
            }
         }
         static float reachNow = 1.0f;
         reachNow += (reach - reachNow) * fminf(1.0f, dt * (reach < reachNow ? 20.0f : 4.0f));
         if (reach < reachNow) reachNow = reach;
         for (int k = 0; k < 3; k++) cam[k] = head[k] + (want[k] - head[k]) * fmaxf(0.12f, reachNow);
      } else if (body.loaded) {
         actors_show(&body, 0, 0);
      }
      if (behind && body.loaded) actors_show(&body, 0, 1);
      if (hitKick > 0.0f) {
         // A blow landing (given or taken): the view jolts and settles.
         float k = hitKick * hitKick * 4.0f;
         look[1] -= k * 0.35f;
         cam[1] -= k * 0.06f;
         if (!paused) hitKick = fmaxf(0.0f, hitKick - dt * 1.6f);
      }
      if (gPlay.shake > 0.0f && !paused) {
         // The ground shakes (the dragon landing, the tower falling).
         float a = gPlay.shake * 0.12f;
         cam[0] += a * sinf(seconds * 37.0f);
         cam[1] += a * sinf(seconds * 53.0f + 1.0f);
         cam[2] += a * sinf(seconds * 41.0f + 2.0f);
      }
      // The head on its side at the block; level again once back on their feet.
      {
         float want = gPlay.kneel ? 1.15f : 0.0f;
         camRoll += (want - camRoll) * fminf(1.0f, dt * 2.5f);
         if (fabsf(camRoll) < 0.001f) camRoll = 0.0f;
         // Roll the up direction about the line of sight.
         float rx = cosf(player.yaw), rz = sinf(player.yaw); // the player's right, level
         up[0] = rx * sinf(camRoll);
         up[1] = cosf(camRoll);
         up[2] = rz * sinf(camRoll);
      }
      Mat4 view = mat_look(cam, look, up);
      Mat4 tvViewProj = mat_mul(mat_perspective(fov, 1280.0f / 720.0f, 0.25f, light.fogEnd + 40.0f), view);
      Mat4 armsViewProj = mat_mul(mat_perspective(55.0f * 3.14159265f / 180.0f, 1280.0f / 720.0f, 0.04f, 20.0f), view);

      // The other two cores: the people's thinking, and the grass and what is on screen.
      int aiRunning = !paused && world.actors.loaded;
      if (aiRunning) {
         ai = (AiJob){&world.actors, &world.terrain, &world.objects, {cam[0], cam[1], cam[2]},
                      {{player.feet[0], player.feet[1], player.feet[2]}, player.yaw, dead, player.flying,
                       gPlay.scene || gPlay.seated || gPlay.kneel || gPlay.wantRaceMenu || (gPlay.autoWalk && !gPlay.autoArrived),
                       gPlay.scene || gPlay.seated || gPlay.kneel || gPlay.wantRaceMenu || gPlay.bound},
                      dt, {0, 0, 0}, 0.0f};
         jobs_start(0, ai_job, &ai);
      }
      scene = (SceneJob){&world.terrain, &world.objects, {cam[0], cam[1], cam[2]}, tvViewProj, light.fogEnd, 0};
      jobs_start(1, scene_job, &scene);

      // Meanwhile on this core: health, magicka and stamina, the clock, the lights, the flames.
      if (!paused) {
         me.sinceHurt += dt;
         me.sinceCast += dt;
         me.sinceTired += dt;
         if (!dead) {
            regen(&me.health, me.max, me.sinceHurt, 5.0f, 1.2f, dt);
            regen(&me.magicka, me.max, me.sinceCast, 1.5f, 6.0f, dt);
            regen(&me.stamina, me.max, me.sinceTired, 1.0f, 10.0f, dt);
         }
         me.hurt = fmaxf(0.0f, me.hurt - dt * 1.2f);
         me.flashH = fmaxf(0.0f, me.flashH - dt);
         me.flashM = fmaxf(0.0f, me.flashM - dt);
         me.flashS = fmaxf(0.0f, me.flashS - dt);
         // The day passes (Skyrim's day lasts 72 real minutes).
         float later = hours + dt * 24.0f / (settings_day_minutes() * 60.0f);
         if (later >= 24.0f) gDay++; // a new day
         hours = fmodf(later, 24.0f);
         banner = fmaxf(0.0f, banner - dt);
         sinceSave += dt;
      }
      // How many lights: indoors and at night four at most (one per pixel, three per vertex),
      // by day outdoors two (the sun does the work); the setting can lower it further. Lights
      // left out still lift the ambient (choose_lights' probe).
      int night = hourNow < 6.0f || hourNow > 20.0f;
      int budget = indoors || night ? 4 : 2;
      int lightsNow = maxLights < budget ? maxLights : budget;
      choose_lights(&light, cam, seconds, lightsNow);
      for (int i = 0; i < QUEST_FIREBALLS && light.lightCount < lightsNow; i++) {
         // Fire landing nearby lights up the walls.
         const QuestFireball *f = &gFireballs[i];
         if (!f->active || !f->exploded || f->boom > 2.0f) continue;
         float dx = f->pos[0] - cam[0], dz = f->pos[2] - cam[2];
         if (dx * dx + dz * dz > 50.0f * 50.0f) continue;
         int k = light.lightCount++;
         float a = 1.0f - f->boom / 2.0f;
         memcpy(light.lightPos[k], f->pos, 12);
         light.lightPos[k][1] += 1.0f;
         light.lightPos[k][3] = 9.0f;
         light.lightColour[k][0] = 1.6f * a;
         light.lightColour[k][1] = 0.8f * a;
         light.lightColour[k][2] = 0.3f * a;
         light.lightColour[k][3] = 0.0f;
      }
      if (casting && maxLights > 0) {
         // The spell lights its surroundings.
         int k = light.lightCount < MAX_LIGHTS ? light.lightCount++ : MAX_LIGHTS - 1;
         float flick = 0.85f + 0.15f * sinf(seconds * 19.0f);
         for (int c = 0; c < 3; c++) light.lightPos[k][c] = leftHand[c] + look[c] * 1.2f;
         light.lightPos[k][3] = 7.0f;
         static const float tint[4][3] = {{1.3f, 0.65f, 0.25f}, {0.5f, 0.8f, 1.3f}, {0.8f, 0.8f, 1.4f}, {1.2f, 1.0f, 0.5f}};
         int el = gLoadout.leftSpell >= 0 ? kSpells[gLoadout.leftSpell].element : 0;
         for (int c = 0; c < 3; c++) light.lightColour[k][c] = tint[el][c] * flick;
      }
      // The map is always drawn in daylight, without point lights.
      Lighting mapLight = light;
      SkyState daySky;
      outdoor_light(12.0f, &daySky, &mapLight);
      if (indoors) indoor_light(&mapLight);
      mapLight.lightCount = 0;
      mapLight.exposure = 1.1f;
      const float repeatsPerUnit = indoors ? 0.0f : REPEATS_PER_CELL / world.terrain.cellSize;
      update_flames(paused ? 0.0f : dt, casting && gLoadout.leftSpell >= 0, gLoadout.leftSpell >= 0 ? kSpells[gLoadout.leftSpell].element : 0,
                    leftHand, look);

      // Back together: what the people did.
      if (aiRunning) {
         jobs_wait(0);
         if (!player.flying && !dead && !gPlay.seated && !gPlay.kneel && !gPlay.wantRaceMenu) {
            player.feet[0] += ai.push[0];
            player.feet[2] += ai.push[2];
         }
      }
      {
         // A prisoner on the cart, at the block or bound: the soldiers do not cut them down.
         int prisoner = gPlay.scene || gPlay.seated || gPlay.kneel || gPlay.wantRaceMenu || gPlay.bound;
         float hurt = (aiRunning && !prisoner ? ai.hurt : 0.0f) + questHurt;
         if (gDevGod) {
            hurt = 0.0f;
            me.health = me.magicka = me.stamina = me.max;
         }
         if (hurt > 0.0f && !dead) {
            hurt *= settings_damage_taken() * armour_factor(&inv);
            if (fpview_blocking() && questHurt <= 0.0f) {
               // Skyrim's block: most of the blow is taken on the guard, paid for in stamina; with
               // no stamina left the guard gives and a heavy blow staggers.
               int spent = me.stamina < 1.0f;
               hurt *= spent ? 0.55f : 0.25f;
               me.stamina = fmaxf(0.0f, me.stamina - hurt * 1.5f);
               me.sinceTired = 0.0f;
               sfx_play("block_hit", player.feet, 0.9f);
               if (spent && hurt > 6.0f) fpview_stagger();
               else fpview_block_hit();
               hitKick = fmaxf(hitKick, 0.1f);
            } else {
               fpview_stagger();
               hitKick = fmaxf(hitKick, 0.2f);
               lungeT = 0.0f;
            }
            me.health -= hurt;
            me.sinceHurt = 0.0f;
            me.hurt = fminf(1.0f, me.hurt + 0.35f + hurt * 0.02f);
            if (me.health <= 0.0f) {
               me.health = 0.0f;
               me.deadTime = 0.01f;
               speech_stop(&conv.speech);
               conv.active = 0;
            }
         }
      }
      if (dead) {
         me.deadTime += dt;
         if (me.deadTime > 4.5f) {
            jobs_wait(1);
            // As in Skyrim: back to the last save (a new game if there is none in the quest).
            saver_flush();
            scan_saves(sd);
            if (gSaveCount > 0 || quests_loaded()) {
               snprintf(gNextLoad, sizeof(gNextLoad), "%s", gSaveCount > 0 ? gSaves[0].path : "");
               result = 2;
               goto leave;
            }
            // Back at the start of this area, as if waking from it.
            actors_calm(&world.actors);
            speech_stop(&ambient);
            player_spawn(&player, &world.terrain, &world.objects, world.terrain.spawn, world.terrain.spawnYaw);
            fighter_reset(&me, 100.0f);
            equip_weapon_visual(&inv);
            notice = "You wake, bruised but alive.";
            noticeUntil = now + OSSecondsToTicks(4);
            jobs_start(1, scene_job, &scene);
         }
      }

      // What people say on their own: shouts in a fight, greetings as the player passes.
      ActEvent ev;
      while (actors_pop_event(&world.actors, &ev)) {
         Actor *ac = &world.actors.actors[ev.actor];
         // Creatures growl, hiss and roar instead of speaking.
         int beast = ACT_CREATURE_KIND(ac->flags);
         if (beast >= 2 && beast <= 7 && beast != 5) {
            static const char *who[] = {"", "", "bear", "spider", "wolf", "", "draugr", "skeever"};
            const char *what = ev.say == SAY_DEATH ? "death" : ev.say == SAY_ALARM ? "aggro" : ev.say == SAY_HIT ? "hurt"
                             : (ev.say == SAY_ATTACK || ev.say == SAY_POWER) ? "attack" : NULL;
            if (what) {
               char name[32];
               snprintf(name, sizeof(name), "%s_%s", who[beast], what);
               float at[3] = {ac->pos[0], ac->pos[1] + 0.8f, ac->pos[2]};
               sfx_play(name, at, 1.0f);
            }
            continue;
         }
         int urgent = ev.say == SAY_DEATH || ev.say == SAY_ALARM || ev.say == SAY_BLEEDOUT;
         if (talking || quests_speaking() || (ambient.info >= 0 && !urgent) || (!urgent && ac->sinceSpoke < 2.5f)) continue;
         int info = dialogue_pick(&world.dialogue, ev.actor, ev.say, ac, &dworld);
         if (info < 0) continue;
         speech_stop(&ambient);
         speech_start(&world.dialogue, &ambient, ev.actor, info);
         frameWhy = "voice";
         ac->sinceSpoke = 0.0f;
      }
      if (!talking && !paused && !dead && ambient.info < 0 && world.dialogue.loaded && !quests_speaking() && !gPlay.scene) {
         chatter -= dt;
         int best = -1;
         float bestD = 3.6f;
         for (uint32_t i = 0; i < world.actors.actorCount; i++) {
            const Actor *ac = &world.actors.actors[i];
            if (ac->state > ST_VARIATION || ac->sinceSpoke < 45.0f) continue;
            float d = hypotf(ac->pos[0] - player.feet[0], ac->pos[2] - player.feet[2]);
            if (d < bestD) {
               bestD = d;
               best = (int)i;
            }
         }
         SayCategory say = SAY_GREET;
         if (best < 0 && chatter <= 0.0f) {
            // Now and then someone nearby mutters to themselves.
            chatter = 20.0f + (rand() % 20);
            float nearest = 12.0f;
            for (uint32_t i = 0; i < world.actors.actorCount; i++) {
               const Actor *ac = &world.actors.actors[i];
               if (ac->state > ST_VARIATION || ac->sinceSpoke < 30.0f) continue;
               float d = hypotf(ac->pos[0] - player.feet[0], ac->pos[2] - player.feet[2]);
               if (d < nearest) {
                  nearest = d;
                  best = (int)i;
               }
            }
            say = SAY_IDLE;
         }
         if (best >= 0) {
            Actor *ac = &world.actors.actors[best];
            int info = dialogue_pick(&world.dialogue, best, say, ac, &dworld);
            ac->sinceSpoke = 0.0f;
            if (info >= 0) {
               speech_start(&world.dialogue, &ambient, best, info);
               frameWhy = "voice";
            }
         }
      }
      if (ambient.info >= 0) {
         float head[3];
         actors_head(&world.actors, ambient.actor, head);
         speech_update(&world.dialogue, &ambient, dt, speaker_volume(cam, head), speaker_pan(cam, player.yaw, head));
      }

      // GamePad: a top-down map, north up. It is drawn into a picture now and then (it hardly
      // changes from one frame to the next) and that picture is shown, shifted, every frame.
      float moved = hypotf(cam[0] - mapCentre[0], cam[2] - mapCentre[2]);
      int mirror = ui.mirror && !inMenu && ui.page != PAGE_TALK && ui.page != PAGE_CONFIRM && ui.page != PAGE_DEV && ui.page != PAGE_PAUSE;
      int redrawMap = !inMenu && !mirror && ui.page == PAGE_MAP &&
                      (mapZoom != ui.zoom || mapArea != world.area || mapAge >= 300 || moved > halfH * 0.08f ||
                       (indoors && fabsf(cam[1] - mapCentre[1]) > 1.5f));

      // The grass and the list of what is on screen must be ready before drawing.
      jobs_wait(1);
      if (scene.grassBuilt && !frameWhy) frameWhy = "grass";

      // Wait for the GPU to finish with this frame's half of the per-frame data, then fill it.
      OSTime cpuEnd = OSGetSystemTime();
      vgfx_begin_render();
      uint32_t parity = vgfx_frame_parity();
      FrameUniforms *tvUniforms = (FrameUniforms *)((uint8_t *)uniforms + parity * 3 * UNIFORM_SLOT);
      FrameUniforms *drcUniforms = (FrameUniforms *)((uint8_t *)uniforms + parity * 3 * UNIFORM_SLOT + UNIFORM_SLOT);
      FrameUniforms *armUniforms = (FrameUniforms *)((uint8_t *)uniforms + parity * 3 * UNIFORM_SLOT + 2 * UNIFORM_SLOT);
      upload_uniforms(tvUniforms, tvViewProj, cam, 1, repeatsPerUnit, &light);
      upload_uniforms(armUniforms, armsViewProj, cam, 0, repeatsPerUnit, &light);
      objects_begin_frame(&world.objects, seconds);

      vgfx_begin_render_tv();
      vgfx_clear_colour(light.fog[0], light.fog[1], light.fog[2], 1.0f);
      if (!indoors) sky_draw(tvUniforms, sizeof(*tvUniforms), light.fogEnd * 0.95f, seconds, &sky);
      // Nearest first: buildings and people hide the land behind them before it is shaded.
      objects_draw_culled(&world.objects, tvUniforms, sizeof(*tvUniforms));
      actors_draw(&world.actors, tvUniforms, sizeof(*tvUniforms), tvViewProj, cam,
                  NPC_DISTANCE < light.fogEnd ? NPC_DISTANCE : light.fogEnd);
      if (behind && body.loaded) {
         actors_draw(&body, tvUniforms, sizeof(*tvUniforms), tvViewProj, cam, 40.0f);
         worn_draw(&body, tvUniforms, sizeof(*tvUniforms), tvViewProj, cam);
      }
      terrain_draw(&world.terrain, tvUniforms, sizeof(*tvUniforms), tvViewProj, cam, light.fogEnd, 0);
      if (horizon) distant_draw(&world.terrain, tvUniforms, sizeof(*tvUniforms), tvViewProj, cam, light.fogEnd);
      grass_draw(&world.objects, tvUniforms, sizeof(*tvUniforms), tvViewProj, cam);
      objects_draw_translucent(&world.objects, tvUniforms, sizeof(*tvUniforms), 0); // moss, dirt layers
      water_draw(tvUniforms, sizeof(*tvUniforms), tvViewProj, &sky.colours, seconds, 0);
      objects_draw_translucent(&world.objects, tvUniforms, sizeof(*tvUniforms), 1); // foam, mist, glows
      fire_draw(&world.objects, tvUniforms, sizeof(*tvUniforms), tvViewProj, cam, seconds);
      {
         // Flames: the spell's stream, and anyone on fire.
         FireSprite sprites[MAX_PARTICLES + 16 + QUEST_FIREBALLS + 24];
         int n = 0;
         // Fire from the sky over Helgen: a streak while it falls, a blaze where it lands.
         for (int i = 0; i < QUEST_FIREBALLS; i++) {
            const QuestFireball *f = &gFireballs[i];
            if (!f->active) continue;
            if (!f->exploded) {
               sprites[n++] = (FireSprite){{f->pos[0], f->pos[1] - 0.7f, f->pos[2]}, 1.6f, (float)i * 3.1f, 1.0f, FIRE_FLAME};
               sprites[n++] = (FireSprite){{f->pos[0] - f->vel[0] * 0.06f, f->pos[1] - f->vel[1] * 0.06f - 0.6f, f->pos[2] - f->vel[2] * 0.06f}, 1.1f, (float)i * 1.7f, 0.6f, FIRE_FLAME};
            } else {
               float t = f->boom / 2.5f;
               sprites[n++] = (FireSprite){{f->pos[0], f->pos[1], f->pos[2]}, 1.2f + 3.0f * (1.0f - t) * fminf(1.0f, f->boom * 6.0f), (float)i, 1.0f - t, FIRE_FLAME};
            }
         }
         if (gBreath.active) {
            // The dragon's breath: a cone of flame from its mouth to where it aims.
            for (int k = 0; k < 24; k++) {
               float u = fmodf((float)k / 24.0f + gBreath.time * 1.6f, 1.0f);
               float p[3];
               for (int c = 0; c < 3; c++) p[c] = gBreath.from[c] + (gBreath.to[c] - gBreath.from[c]) * u;
               float fade = fminf(1.0f, gBreath.time * 4.0f) * fminf(1.0f, (gBreath.length - gBreath.time) * 3.0f);
               sprites[n++] = (FireSprite){{p[0], p[1] - 0.5f * u, p[2]}, 0.8f + 2.6f * u, (float)k * 0.7f, fmaxf(0.0f, fade) * (1.0f - 0.4f * u), FIRE_FLAME};
            }
         }
         for (int i = 0; i < gFlameCount; i++) {
            const Particle *p = &gFlames[i];
            if (p->age < 0.0f) continue;
            float t = p->age / p->life;
            float h = p->element == FIRE_HEAL ? 0.12f + t * 0.1f : 0.25f + t * 0.9f;
            sprites[n++] = (FireSprite){{p->pos[0], p->pos[1] - 0.25f * t, p->pos[2]}, h, p->seed, (1.0f - t) * 0.8f, (float)p->element};
         }
         for (uint32_t i = 0; i < world.actors.actorCount && n < MAX_PARTICLES + 16; i++) {
            const Actor *ac = &world.actors.actors[i];
            if (ac->burn <= 0.0f || !ac->visible) continue;
            sprites[n++] = (FireSprite){{ac->pos[0], ac->pos[1], ac->pos[2]}, 1.7f, (float)i, fminf(1.0f, ac->burn), FIRE_FLAME};
         }
         fire_draw_sprites(&world.objects, sprites, n, tvUniforms, sizeof(*tvUniforms), seconds);
      }
      // The player's arms last, in front of everything (their own depth range).
      if (!behind && !dead && me.weaponOut && !player.flying && fpview_ready() && !gPlay.bound && !gPlay.seated && !gPlay.kneel) {
         GX2SetViewport(0.0f, 0.0f, 1280.0f, 720.0f, 0.0f, 0.02f);
         fpview_draw(armUniforms, sizeof(*armUniforms), cam, player.yaw, player.pitch, leftHand);
         if (gLoadout.leftSpell >= 0) { // the spell ready in the left hand
            FireSprite hand = {{leftHand[0], leftHand[1] - 0.08f, leftHand[2]}, casting ? 0.34f : 0.2f, 3.0f, 1.0f,
                               (float)kSpells[gLoadout.leftSpell].element};
            fire_draw_sprites(&world.objects, &hand, 1, armUniforms, sizeof(*armUniforms), seconds);
         }
         GX2SetViewport(0.0f, 0.0f, 1280.0f, 720.0f, 0.0f, 1.0f);
      } else if (behind) {
         // Flames leave the body's left hand, not the camera.
         float fx = sinf(player.yaw), fz = -cosf(player.yaw);
         leftHand[0] = player.feet[0] + fx * 0.55f + fz * 0.3f;
         leftHand[1] = player.feet[1] + 1.25f;
         leftHand[2] = player.feet[2] + fz * 0.55f - fx * 0.3f;
      } else {
         for (int k = 0; k < 3; k++) leftHand[k] = cam[k] + look[k] * 0.6f;
      }

      // The heads-up display.
      if (inMenu) {
         menu_draw(&menu, UI_TV, &inv, &world.shops);
      } else if (cmenu.mode == CM_MAP) {
         draw_tv_world_map(&world, &player);
      } else if (cmenu.mode != CM_CLOSED) {
         float statsNow[3] = {me.max, me.max, me.max};
         static const char *const races[10] = {"Argonian", "Breton", "Dark Elf", "High Elf", "Imperial", "Khajiit", "Nord", "Orc", "Redguard", "Wood Elf"};
         charmenu_draw(&cmenu, UI_TV, &gLoadout, statsNow, gPlay.race >= 0 && gPlay.race < 10 ? races[gPlay.race] : "Prisoner");
      } else {
         ui_begin(UI_TV, 1280.0f, 720.0f);
         if (gPlay.blur > 0.0f) {
            // Waking in the cart: the world swims back into focus.
            uint32_t a = (uint32_t)(fminf(1.0f, gPlay.blur * 0.5f) * 200.0f);
            ui_rect(0, 0, 1280, 720, 0xD8D4CC00 | a);
         }
         if (gPlay.fade > 0.0f) ui_rect(0, 0, 1280, 720, 0x00000000 | (uint32_t)(fminf(1.0f, gPlay.fade) * 255.0f));
         if (ui.page == PAGE_PAUSE) {
            char date[64], clock[24], where[96];
            skyrim_date(gDay, date, sizeof(date));
            clock_text(hourNow, clock, sizeof(clock));
            snprintf(where, sizeof(where), "%s", world.area < gAreaCount ? gAreas[world.area].name : "");
            draw_pause_tv(&ui, where, date, clock);
         } else if (ui.page != PAGE_CONFIRM) {
            HudMarker markers[48];
            int mc = 0;
            for (uint32_t i = 0; i < world.objects.doorCount && mc < 8; i++) {
               const ObjDoor *d = &world.objects.doors[i];
               if ((int)d->target >= gAreaCount || (int)d->target == world.area) continue;
               bearing_to(player.feet, d->position, &markers[mc]);
               markers[mc].rgba = 0xE8C860FF;
               markers[mc++].big = 1;
            }
            for (int i = 0; i < gPoiCount && mc < 20 && !indoors; i++) {
               if (hypotf(gPois[i].pos[0] - player.feet[0], gPois[i].pos[2] - player.feet[2]) > 220.0f) continue;
               bearing_to(player.feet, gPois[i].pos, &markers[mc]);
               markers[mc].rgba = 0xD8D2C4FF;
               markers[mc++].big = 0;
            }
            if (marker.set) {
               bearing_to(player.feet, marker.pos, &markers[mc]);
               markers[mc].rgba = 0x4A9AF0FF;
               markers[mc++].big = 1;
            }
            {
               // The quests' objectives, as Skyrim's white markers.
               float targets[8 * 3];
               int tc = quests_targets(targets, 8);
               for (int k = 0; k < tc && mc < 40; k++) {
                  bearing_to(player.feet, targets + k * 3, &markers[mc]);
                  markers[mc].rgba = 0xFFFFFFFF;
                  markers[mc++].big = 1;
               }
            }
            int fighting = 0;
            for (uint32_t i = 0; i < world.actors.actorCount && mc < 48; i++) {
               const Actor *ac = &world.actors.actors[i];
               if (!ac->hostile || ac->state == ST_DEAD) continue;
               fighting = 1;
               bearing_to(player.feet, ac->pos, &markers[mc]);
               markers[mc].rgba = 0xE03A28FF;
               markers[mc++].big = 0;
            }
            hud_compass(player.yaw, markers, mc);
            {
               // The health of whoever the player is fighting, as Skyrim shows it under the
               // compass: there while they are being hurt, gone a few seconds after.
               static float enemyA, enemyFrac;
               static int enemyWho = -1;
               int who = actors_last_struck(&world.actors, 6.0f);
               if (who >= 0) {
                  const Actor *ac = &world.actors.actors[who];
                  enemyWho = who;
                  enemyFrac = ac->maxHealth > 0.0f ? ac->health / ac->maxHealth : 0.0f;
               } else if (enemyWho >= 0 && (uint32_t)enemyWho < world.actors.actorCount &&
                          world.actors.actors[enemyWho].state == ST_DEAD) {
                  enemyFrac = 0.0f; // the bar empties as they fall
               }
               float want = who >= 0 && !talking ? 1.0f : 0.0f;
               enemyA += (want - enemyA) * fminf(1.0f, dt * (want > enemyA ? 10.0f : 2.0f));
               if (enemyWho >= 0 && (uint32_t)enemyWho < world.actors.actorCount)
                  hud_enemy(dialogue_name(&world.dialogue, enemyWho), enemyFrac, enemyA);
               if (enemyA < 0.01f && who < 0) enemyWho = -1;
            }
            int hudMode = settings_hud();
            int needed = me.health < me.max - 0.5f || me.magicka < me.max - 0.5f || me.stamina < me.max - 0.5f || fighting ||
                         me.flashH > 0 || me.flashM > 0 || me.flashS > 0;
            float wantAlpha = hudMode == 2 ? 1.0f : hudMode == 1 && needed ? 1.0f : 0.0f;
            me.hudAlpha += (wantAlpha - me.hudAlpha) * fminf(1.0f, dt * (wantAlpha > me.hudAlpha ? 8.0f : 1.5f));
            // Each bar on its own, as Skyrim shows them: there while it is not full (or in a
            // fight, or flashing), fading out a moment after it fills.
            static float barA[3];
            float vals[3] = {me.health, me.magicka, me.stamina}, flashes[3] = {me.flashH, me.flashM, me.flashS};
            for (int k = 0; k < 3; k++) {
               float want = hudMode == 2 ? 1.0f : (vals[k] < me.max - 0.5f || fighting || flashes[k] > 0.0f) ? 1.0f : 0.0f;
               barA[k] += (want - barA[k]) * fminf(1.0f, dt * (want > barA[k] ? 8.0f : 1.2f));
            }
            HudBars bars = {me.health / me.max, me.magicka / me.max, me.stamina / me.max, me.flashH, me.flashM, me.flashS, me.hudAlpha,
                            barA[0], barA[1], barA[2]};
            hud_bars(&bars);
            if (sneaking && me.hudAlpha > 0.01f) centred(1280, 392, 15, 0xC8BFA4C0, "SNEAKING"); // under the crosshair
            if (!talking && !dead && !gPlay.seated && !gPlay.kneel && !questMenu) hud_crosshair(target >= 0 || lootTarget >= 0 || lootThing >= 0 || leverThing >= 0 || openDoor >= 0);
            if (talking && conv.menu) {
               const char *opts[CONV_OPTIONS];
               for (int i = 0; i < conv.optionCount; i++) opts[i] = conversation_option(&world.dialogue, &conv, i);
               hud_dialogue(dialogue_name(&world.dialogue, conv.actor), opts, conv.optionCount, conv.selected, 330.0f - conv.optionCount * 15.0f, 32.0f);
            } else if (target >= 0) {
               hud_prompt("A", shop_open(&world.shops, target, dworld.hour) && !world.dialogue.loaded ? "Trade" : "Talk",
                          dialogue_name(&world.dialogue, target));
            } else if (lootTarget >= 0) {
               hud_prompt("A", "Search", dialogue_name(&world.dialogue, lootTarget));
            } else if (leverThing >= 0) {
               hud_prompt("A", "Pull", "Lever");
            } else if (lootThing >= 0) {
               const LootEntry *e = &world.loot.entries[lootThing];
               hud_prompt("A", e->container ? "Search" : "Take", e->name);
            } else if (openDoor >= 0) {
               const ObjOpenDoor *od = &world.objects.openDoors[openDoor];
               static const char *levels[] = {"Novice", "Apprentice", "Adept", "Expert", "Master"};
               char what[48] = "Door";
               if (od->locked && !objects_door_is_open(&world.objects, openDoor))
                  snprintf(what, sizeof(what), "Door (%s)", od->lock >= 255 ? "Requires Key" : levels[od->lock >= 100 ? 4 : od->lock / 25]);
               hud_prompt("A", objects_door_is_open(&world.objects, openDoor) ? "Close" : od->locked ? "Unlock" : "Open", what);
            } else if (door >= 0) {
               char prompt[96];
               door_prompt(world.area, (int)world.objects.doors[door].target, prompt, sizeof(prompt));
               hud_prompt("A", prompt, "");
            }
            if (settings_subtitles()) {
               int who = -1;
               const char *questLine = quests_subtitle(&who);
               if (questLine) {
                  const char *name = who >= 0 && (uint32_t)who < world.dialogue.actorCount ? dialogue_name(&world.dialogue, who) : "";
                  hud_subtitle(name, questLine);
               } else {
                  const Speech *sp = talking ? &conv.speech : &ambient;
                  const char *line = speech_subtitle(&world.dialogue, sp);
                  if (line) hud_subtitle(talking ? "" : dialogue_name(&world.dialogue, sp->actor), line);
               }
            }
            if (banner > 0.0f && world.area < gAreaCount) {
               // The place's name on arrival, as Skyrim shows it.
               float a = fminf(1.0f, banner) * fminf(1.0f, (3.5f - banner) * 3.0f + 0.2f);
               uint32_t alpha = (uint32_t)(a * 255.0f);
               const char *name = gAreas[world.area].name;
               float w = ui_text_width(34, name);
               ui_rect(640 - w * 0.5f - 60, 210, w + 120, 1, 0xC8BFA400 | (alpha * 3 / 4));
               ui_text(640 - w * 0.5f, 222, 34, 0xEDE8DC00 | alpha, name);
               ui_rect(640 - w * 0.5f - 60, 270, w + 120, 1, 0xC8BFA400 | (alpha * 3 / 4));
            }
            if (gPlay.bannerTime > 0.0f) {
               // "Unbound  -  Started", as Skyrim announces a quest.
               float a = fminf(1.0f, gPlay.bannerTime) * fminf(1.0f, (4.5f - gPlay.bannerTime) * 3.0f + 0.2f);
               uint32_t alpha = (uint32_t)(fmaxf(0.0f, fminf(1.0f, a)) * 255.0f);
               centred(1280, 150, 20, 0xC8BFA400 | alpha, gPlay.bannerSub);
               centred(1280, 176, 36, 0xEDE8DC00 | alpha, gPlay.banner);
               float w = ui_text_width(36, gPlay.banner);
               ui_rect(640 - w * 0.5f - 50, 222, w + 100, 1, 0xC8BFA400 | (alpha * 3 / 4));
            }
            if (gPlay.noticeTime > 0.0f && gPlay.notice[0]) {
               // The new objective, top left.
               uint32_t alpha = (uint32_t)(fminf(1.0f, gPlay.noticeTime) * 255.0f);
               ui_rect(56, 128, ui_text_width(20, gPlay.notice) + 28, 34, 0x00000000 | (alpha / 2));
               ui_text(70, 134, 20, 0xF4EFE200 | alpha, gPlay.notice);
            }
            if (raceMenu) {
               // The race menu: Skyrim's ten races, and male or female.
               ui_rect(40, 120, 400, 470, 0x0C0C10E0); // to the side: the character shows in the middle
               centred(480, 136, 28, 0xEDE8DCFF, "Who are you?");
               ui_rect(60, 178, 360, 1, 0x5A564EFF);
               for (int r = 0; r < 10; r++) {
                  int on = r == raceSel;
                  if (on) ui_rect(60, 190 + r * 32, 360, 30, 0x2E2A22F0);
                  centred(480, 194 + r * 32, 21, on ? 0xF4EFE2FF : 0x9A958CFF, quests_race_name(r));
               }
               char sex[64];
               snprintf(sex, sizeof(sex), "%s    <  Face %d  >", sexSel ? "Female" : "Male", faceSel + 1);
               centred(480, 520, 22, 0xC8BFA4FF, sex);
               centred(480, 552, 15, 0x7C786FFF, "Up / down: race    Left / right: face");
               centred(480, 572, 15, 0x7C786FFF, "X: male or female    A: done");
            } else if (choiceMenu && gPlay.choiceCount > 0) {
               float y0 = 300.0f - gPlay.choiceCount * 18.0f;
               const char *opts[QUEST_CHOICES];
               for (int k = 0; k < gPlay.choiceCount; k++) opts[k] = gPlay.choices[k];
               hud_dialogue("", opts, gPlay.choiceCount, choiceSel, y0, 36.0f);
            }
            hud_damage(me.hurt);
            if (dead) hud_message("You Died", "", fminf(1.0f, me.deadTime / 1.5f));
         } else {
            ui_rect(0, 0, 1280, 720, 0x000000A8);
            centred(1280, 280, 36, 0xEDE8DCFF, "Return to the main menu?");
            const char *opts[2] = {"Yes", "No"};
            for (int i = 0; i < 2; i++) {
               float cx = 640 + (i == 0 ? -110 : 110), tw = ui_text_width(30, opts[i]);
               int on = (i == 0) == (ui.confirmYes != 0);
               if (on) {
                  ui_rect(cx - tw * 0.5f - 44, 375, 30, 2, 0xC8BFA4FF);
                  ui_rect(cx + tw * 0.5f + 14, 375, 30, 2, 0xC8BFA4FF);
               }
               ui_text(cx - tw * 0.5f, 361, 30, on ? 0xF4EFE2FF : 0x8A867CFF, opts[i]);
            }
            centred(1280, 450, 18, 0x9A958CFF, "Left / right to choose, A to confirm, B to stay");
         }
         if (settings_show_fps()) {
            char line[48];
            int h = (int)hourNow, m = (int)((hourNow - h) * 60.0f);
            snprintf(line, sizeof(line), "%.0f fps   %02d:%02d", stats.fps, h % 24, m);
            ui_rect(16, 64, ui_text_width(18, line) + 20, 30, 0x00000090);
            ui_text(26, 70, 18, 0xF4EFE2FF, line);
         }
         if (notice && now < noticeUntil) {
            ui_rect(0, 90, 1280, 40, 0x000000A0);
            centred(1280, 100, 20, 0xF4EFE2FF, notice);
         }
         ui_end();
      }
      vgfx_finish_render_tv();

      vgfx_begin_render_drc();
      vgfx_clear_colour(0.10f, 0.12f, 0.16f, 1.0f);
      if (redrawMap) {
         if (!frameWhy) frameWhy = "GamePad map";
         // Indoors the camera sits just above the player, under the roof; outdoors high above.
         float top = indoors ? cam[1] + 2.5f : world.terrain.maxHeight + 200.0f;
         float depth = indoors ? 30.0f : world.terrain.maxHeight - world.terrain.minHeight + 300.0f;
         float mapEye[3] = {cam[0], top, cam[2]};
         float down[3] = {0.0f, -1.0f, 0.0f}, north[3] = {0.0f, 0.0f, -1.0f};
         Mat4 drcViewProj = mat_mul(mat_ortho(-halfW, halfW, -halfH, halfH, 1.0f, depth), mat_look(mapEye, down, north));
         upload_uniforms(drcUniforms, drcViewProj, cam, 0, repeatsPerUnit, &mapLight);
         maptarget_begin(&gMap, 0.10f, 0.12f, 0.16f);
         terrain_draw(&world.terrain, drcUniforms, sizeof(*drcUniforms), drcViewProj, NULL, 0.0f, 1);
         objects_draw(&world.objects, drcUniforms, sizeof(*drcUniforms), drcViewProj, NULL, 0.0f, halfH * 0.015f);
         water_draw(drcUniforms, sizeof(*drcUniforms), drcViewProj, &daySky.colours, seconds, 1);
         maptarget_end(&gMap);
         memcpy(mapCentre, cam, sizeof(mapCentre));
         mapZoom = ui.zoom;
         mapArea = world.area;
         mapAge = 0;
      } else {
         mapAge++;
      }
      if (inMenu) {
         menu_draw(&menu, UI_DRC, &inv, &world.shops);
      } else if (cmenu.mode != CM_CLOSED && cmenu.mode != CM_MAP) {
         charmenu_draw(&cmenu, UI_DRC, &gLoadout, NULL, NULL);
      } else if (mirror) {
         // The game itself (the TV's picture, just drawn), with a way back to the pages.
         ui_begin(UI_DRC, 854.0f, 480.0f);
         ui_image(vgfx_tv_texture(), 0, 0, 854, 480);
         draw_button(BTN_UNMIRROR, &ui, 0);
         ui_end();
      } else {
         // Where the picture's centre is now, relative to the player in the middle.
         float mapOffset[2] = {(mapCentre[0] - cam[0]) / halfW * MAP_W * 0.5f, (mapCentre[2] - cam[2]) / halfH * MAP_H * 0.5f};
         draw_pad_overlay(&ui, &world, &player, cam, &stats, mapOffset, &conv, sd, &marker);
      }
      vgfx_finish_render_drc();

      vgfx_finish_render();
      float cpu = (float)OSTicksToMicroseconds(cpuEnd - now) / 1000.0f;
      stats.cpuMs = stats.cpuMs * 0.9f + cpu * 0.1f;
   }
leave:
   if (result != 2 && me.deadTime <= 0.0f && quests_can_save()) { // for "Continue"
      SaveState st = {world.area, player.feet, player.yaw, hours, me.health, played, &inv};
      write_save_kind(sd, SAVE_AUTO, &st, 1);
   }
   speech_stop(&ambient);
   speech_stop(&conv.speech);
   spare_drop_ex(1);
   free_area(&world);
   return result;
}

// Start-up, step by step: shown on the loading screen, and timed into startup-log.txt on the
// SD card so a slow start can be traced to what is slow.
static OSTime gBootStart, gBootLast;
static char gBootLog[2048];
static int gBootLogLen;
static void boot_step(float fraction, const char *doing)
{
   OSTime now = OSGetSystemTime();
   if (!gBootStart) gBootStart = gBootLast = now;
   else if (gBootLogLen < (int)sizeof(gBootLog) - 96)
      gBootLogLen += snprintf(gBootLog + gBootLogLen, sizeof(gBootLog) - (size_t)gBootLogLen, "%6u ms  (total %6u ms)\n",
                              (unsigned)OSTicksToMilliseconds(now - gBootLast), (unsigned)OSTicksToMilliseconds(now - gBootStart));
   gBootLast = now;
   if (doing && gBootLogLen < (int)sizeof(gBootLog) - 96)
      gBootLogLen += snprintf(gBootLog + gBootLogLen, sizeof(gBootLog) - (size_t)gBootLogLen, "%-40s", doing);
   gLastLoadFrame = 0; // draw this step at once
   loading_progress(fraction, doing);
}

static void boot_log_write(const char *sd)
{
   char path[256];
   snprintf(path, sizeof(path), "%s/wiiu/mudcrab/startup-log.txt", sd);
   FILE *f = fopen(path, "w");
   if (!f) return;
   fwrite(gBootLog, 1, (size_t)gBootLogLen, f);
   fclose(f);
}

int main(int argc, char **argv)
{
   WHBProcInit();
   vgfx_init();
   jobs_init(); // workers on cores 0 and 2
   saver_start();

   if (!WHBMountSdCard()) {
      show_error("The SD card could not be mounted.");
      WHBProcShutdown();
      return 0;
   }
   const char *sd = WHBGetSdCardMountPath();
   const char *error = ui_init();
   if (!error) boot_step(0.02f, "Reading the sky");
   if (!error) error = sky_load(sd, gTimes);
   if (!error) boot_step(0.08f, "Reading the items");
   if (!error) error = items_load(sd);
   if (error) {
      show_error(error);
      quit();
      return 0;
   }
   boot_step(0.15f, "Reading the list of places");
   load_areas(sd);
   detect_area_layout(sd);
   boot_step(0.30f, "Reading the shared textures' index");
   texstore_open(sd);
   settings_load(sd);
   boot_step(0.35f, "Drawing the emblem");
   logo_load(sd);
   boot_step(0.40f, "Tuning the music");
   music_init(sd);
   music_set_volume(settings_music_volume(), settings_voice_volume());
   boot_step(0.50f, "Loading the sounds");
   sfx_init(sd);
   sfx_set_volume(settings_voice_volume());
   // (The world map picture and the distant land are read when a game starts, not here.)

   void *uniforms = MEMAllocFromDefaultHeapEx(6 * UNIFORM_SLOT, GX2_UNIFORM_BLOCK_ALIGNMENT);
   if (!uniforms) error = "Out of memory";
   if (!error) error = fire_init();
   if (!error) error = maptarget_init(&gMap, (uint32_t)MAP_W, (uint32_t)MAP_H);
   if (!error) boot_step(0.65f, "Reading your arms and sword");
   if (!error) error = fpview_load(sd);
   if (error) {
      show_error(error);
      quit();
      return 0;
   }
   // The quests (Unbound, Before the Storm...): optional, without them the game is free play.
   boot_step(0.85f, "Reading the quests");
   error = quests_load(sd);
   boot_step(1.0f, "Ready");
   boot_log_write(sd);
   if (error) {
      show_error(error);
      quit();
      return 0;
   }
   // The title menu, the world, and back to the menu as often as the player likes.
   for (;;) {
      int choice = run_menu(sd);
      if (choice == MENU_QUIT) break;
      music_set_volume(settings_music_volume(), settings_voice_volume());
      const char *file = choice == MENU_NEW ? "" : gNextLoad;
      int again;
      // 2: load another save (from the GamePad, or after dying) without the title menu.
      while ((again = run_world(sd, uniforms, file, &error)) == 2 && !error) file = gNextLoad;
      if (error) {
         show_error(error);
         quit();
         return 0;
      }
      if (!again) break;
      music_set_mode(MUSIC_MENU);
   }
   quests_free();
   sfx_free();

   vgfx_wait_idle();
   MEMFreeToDefaultHeap(uniforms);
   fpview_free();
   if (gLogoReady) free_texture(&gLogo);
   items_free();
   maptarget_free(&gMap);
   if (gWorldMapReady) free_texture(&gWorldMap);
   distant_free();
   fire_free();
   sky_free();
   ui_free();
   saver_stop();
   jobs_shutdown();
   vgfx_shutdown();
   quit();
   return 0;
}
