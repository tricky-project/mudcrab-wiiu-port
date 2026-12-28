#include "actors.h"
#include "jobs.h"
#include "navmesh.h"

#include "skinshaders_bin.h" // data/skinshaders.bin: shaders/skin.* compiled by glslcompiler
#include "player.h"
#include "vgfx.h"

#include <coreinit/cache.h>
#include <coreinit/memdefaultheap.h>
#include <gx2/draw.h>
#include <gx2/mem.h>
#include <gx2/registers.h>
#include <gx2/shaders.h>
#include <gx2r/draw.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define ACTORS_DIR "/wiiu/mudcrab/"
#define ACTORS_VERSION 4
#define VERTEX_SIZE 32
#define SLOT_BYTES 4096
#define RING_SLOTS 384          // skinned draws per frame
#define ANIMATE_DISTANCE 90.0f  // further NPCs keep their last pose
#define FULL_RATE_DISTANCE 22.0f // nearer NPCs are posed every frame, further ones every other
#define WANDER_RADIUS 8.0f      // how far NPCs without a patrol stroll from where Skyrim placed them
#define MAX_ROUTE_REACH 160.0f  // patrol markers further than this from home are left out
#define WALK_SPEED 1.35f        // render units per second (Skyrim's ~86 units/s walk)
#define RUN_SPEED 3.6f
#define TURN_SPEED 2.5f         // radians per second
#define COMBAT_TURN 6.0f
#define BLEND_TIME 0.25f        // seconds to cross-fade between animations
#define NPC_RADIUS 0.4f
#define REACH 1.75f             // melee reach of NPCs (render units, ~110 Creation units)
#define ALARM_RADIUS 45.0f      // guards this close come running when the player attacks someone
#define GIVE_UP_DISTANCE 70.0f
#define BLEEDOUT_TIME 12.0f

typedef struct {
   float rows[12];
   float tint[4];
   float params[4];
   float bones[ACT_MAX_PART_BONES * 12];
} SkinUniforms;
_Static_assert(sizeof(SkinUniforms) <= SLOT_BYTES, "skin uniforms fit a slot");

static uint32_t rng(uint32_t *s)
{
   uint32_t x = *s ? *s : 0x9e3779b9u;
   x ^= x << 13; x ^= x >> 17; x ^= x << 5;
   *s = x;
   return x;
}
static float rnd(uint32_t *s) { return (float)(rng(s) >> 8) / 16777216.0f; }

static WHBGfxShaderGroup sActGroup; // shared by every area's people, made once

static const char *init_shaders(Actors *a)
{
   if (!sActGroup.vertexShader) {
      if (gfx_on_loader()) return "The character shaders must be made on the graphics core first.";
      if (!WHBGfxLoadGFDShaderGroup(&sActGroup, 0, skinshaders_bin) ||
          !WHBGfxInitShaderAttribute(&sActGroup, "aPosition", 0, 0, GX2_ATTRIB_FORMAT_FLOAT_32_32_32) ||
          !WHBGfxInitShaderAttribute(&sActGroup, "aNormal", 0, 12, GX2_ATTRIB_FORMAT_SNORM_8_8_8_8) ||
          !WHBGfxInitShaderAttribute(&sActGroup, "aUV", 0, 16, GX2_ATTRIB_FORMAT_FLOAT_32_32) ||
          !WHBGfxInitShaderAttribute(&sActGroup, "aWeights", 0, 24, GX2_ATTRIB_FORMAT_UNORM_8_8_8_8) ||
          !WHBGfxInitShaderAttribute(&sActGroup, "aBones", 0, 28, GX2_ATTRIB_FORMAT_UNORM_8_8_8_8) ||
          !WHBGfxInitFetchShader(&sActGroup)) {
         memset(&sActGroup, 0, sizeof(sActGroup));
         return "The built-in character shaders failed to load.";
      }
   }
   a->group = sActGroup;
   GX2UniformBlock *vf = GX2GetVertexUniformBlock(a->group.vertexShader, "Frame");
   GX2UniformBlock *pf = GX2GetPixelUniformBlock(a->group.pixelShader, "Frame");
   GX2UniformBlock *vs = GX2GetVertexUniformBlock(a->group.vertexShader, "Skin");
   GX2UniformBlock *ps = GX2GetPixelUniformBlock(a->group.pixelShader, "Skin");
   if (!vf || !vs || !ps) return "The character shaders are missing their uniform blocks.";
   a->vsFrame = vf->offset;
   a->psFrame = pf ? pf->offset : 0;
   a->vsSkin = vs->offset;
   a->psSkin = ps->offset;
   for (uint32_t i = 0; i < a->group.pixelShader->samplerVarCount; i++)
      if (strcmp(a->group.pixelShader->samplerVars[i].name, "uDiffuse") == 0)
         a->samplerUnit = a->group.pixelShader->samplerVars[i].location;
   GX2InitSampler(&a->sampler, GX2_TEX_CLAMP_MODE_WRAP, GX2_TEX_XY_FILTER_MODE_LINEAR);
   GX2InitSamplerZMFilter(&a->sampler, GX2_TEX_Z_FILTER_MODE_NONE, GX2_TEX_MIP_FILTER_MODE_LINEAR);
   return NULL;
}

static float ground_under(const Terrain *t, Objects *o, float x, float z, float y)
{
   if (!t || !o) return NAN;
   float g = world_ground(t, o, x, z, y + 0.6f, y - 3.0f);
   return isinf(g) ? NAN : g;
}

// Patrol routes (<area>patrols.bin, next to <area>actors.bin). Without them people stroll
// around where they stand.
static void load_patrols(Actors *a, const char *sdRoot, const char *file, const Terrain *t, Objects *o)
{
   char name[128], path[256];
   snprintf(name, sizeof(name), "%s", file);
   char *at = strstr(name, "actors.bin");
   if (!at) return;
   snprintf(at, sizeof(name) - (size_t)(at - name), "patrols.bin");
   snprintf(path, sizeof(path), "%s%s%s", sdRoot, ACTORS_DIR, name);
   uint32_t size = 0;
   uint8_t *d = read_file_progress(path, &size, NULL, 0, 0, NULL);
   if (!d) return;
   uint32_t count = size >= 16 ? be32(d + 8) : 0, points = size >= 16 ? be32(d + 12) : 0;
   if (size < 16 || memcmp(d, "MCWP", 4) != 0 || be32(d + 4) != 1 || count != a->actorCount ||
       16ull + count * 8ull + points * 12ull > size) {
      free(d); // from another pack: everyone strolls instead
      return;
   }
   a->routePoints = malloc((points + 1) * 12);
   if (!a->routePoints) {
      free(d);
      return;
   }
   const uint8_t *pts = d + 16 + count * 8;
   uint32_t kept = 0;
   for (uint32_t i = 0; i < count; i++) {
      Actor *ac = &a->actors[i];
      const uint8_t *h = d + 16 + i * 8;
      uint32_t first = be32(h);
      uint16_t n = (uint16_t)((h[4] << 8) | h[5]), flags = (uint16_t)((h[6] << 8) | h[7]);
      if (first + n > points) continue;
      ac->route = kept;
      for (uint32_t k = 0; k < n; k++) {
         float x = bef(pts + (first + k) * 12), y = bef(pts + (first + k) * 12 + 4), z = bef(pts + (first + k) * 12 + 8);
         if (hypotf(x - ac->home[0], z - ac->home[2]) > MAX_ROUTE_REACH) continue;
         float g = ground_under(t, o, x, z, y + 0.5f);
         if (isnan(g)) continue; // nowhere to stand
         float *q = a->routePoints + kept * 3;
         q[0] = x;
         q[1] = g;
         q[2] = z;
         kept++;
      }
      ac->routeCount = kept - ac->route;
      ac->routeLoop = (flags & 1) != 0;
      ac->routeDir = 1;
      if (ac->routeCount == 1) { // a post: they stay around it
         const float *q = a->routePoints + ac->route * 3;
         memcpy(ac->home, q, 12);
         ac->routeCount = 0;
      }
      // Start somewhere along the route, so the guards are spread out.
      if (ac->routeCount) ac->routeAt = (int)(rng(&ac->seed) % ac->routeCount);
   }
   a->routePointCount = kept;
   free(d);
}

const char *actors_load(Actors *a, const char *sdRoot, const char *file, const Terrain *t, Objects *o)
{
   static char error[200];
   memset(a, 0, sizeof(*a));
   char path[256];
   uint32_t size = 0;
   snprintf(path, sizeof(path), "%s%s%s", sdRoot, ACTORS_DIR, file);
   uint8_t *data = read_file_progress(path, &size, NULL, 0, 0, NULL);
   if (!data) return NULL; // no people packed for this area
   const char *fail = NULL;
   if (size < 64 || memcmp(data, "MCWA", 4) != 0 || be32(data + 4) != ACTORS_VERSION) {
      snprintf(error, sizeof(error), "%s is from an older packer: run wiiu-pack again and copy the new files", file);
      fail = error;
      goto done;
   }
   a->skeletonCount = be32(data + 8);
   a->animCount = be32(data + 12);
   a->textureCount = be32(data + 16);
   a->partCount = be32(data + 20);
   a->actorCount = be32(data + 24);
   a->partRefCount = be32(data + 28);
   uint32_t vertexBytes = be32(data + 32), indexBytes = be32(data + 36);
   a->namedCount = be32(data + 40);
   const uint8_t *p = data + 64, *end = data + size;
#define NEED(n)                                                                                      \
   do {                                                                                              \
      if (p + (n) > end) {                                                                           \
         snprintf(error, sizeof(error), "%s is truncated; copy it to the SD card again", file);     \
         fail = error;                                                                               \
         goto done;                                                                                  \
      }                                                                                              \
   } while (0)

   if ((fail = init_shaders(a))) goto done;
   a->skeletons = calloc(a->skeletonCount + 1, sizeof(ActSkeleton));
   a->anims = calloc(a->animCount + 1, sizeof(ActAnim));
   a->textures = calloc(a->textureCount + 1, sizeof(GX2Texture));
   a->parts = calloc(a->partCount + 1, sizeof(ActPart));
   a->actors = calloc(a->actorCount + 1, sizeof(Actor));
   a->partRefs = calloc(a->partRefCount + 1, sizeof(uint32_t));
   a->named = calloc(a->namedCount + 1, sizeof(ActNamed));
   if (!a->skeletons || !a->anims || !a->textures || !a->parts || !a->actors || !a->partRefs || !a->named) {
      fail = "Out of memory for NPCs";
      goto done;
   }
   uint32_t maxBones = 1;
   for (uint32_t s = 0; s < a->skeletonCount; s++) {
      NEED(4 + BONE_NAMED * 4 + RAG_BONES * 4);
      ActSkeleton *sk = &a->skeletons[s];
      sk->boneCount = be32(p);
      for (int k = 0; k < BONE_NAMED; k++) sk->named[k] = be32(p + 4 + k * 4);
      p += 4 + BONE_NAMED * 4;
      for (int k = 0; k < RAG_BONES; k++) sk->rag[k] = be32(p + k * 4);
      p += RAG_BONES * 4;
      NEED(sk->boneCount * 40);
      sk->bones = malloc(sk->boneCount * sizeof(ActBone) + 4);
      if (!sk->bones) { fail = "Out of memory for NPCs"; goto done; }
      for (uint32_t b = 0; b < sk->boneCount; b++, p += 40) {
         ActBone *bone = &sk->bones[b];
         bone->parent = (int32_t)be32(p);
         for (int k = 0; k < 3; k++) bone->t[k] = bef(p + 4 + k * 4);
         for (int k = 0; k < 4; k++) bone->r[k] = bef(p + 16 + k * 4);
         bone->s = bef(p + 32);
         bone->flags = be32(p + 36);
         if (bone->parent >= (int32_t)b) bone->parent = -1; // parents come first
      }
      for (int k = 0; k < BONE_NAMED; k++)
         if (sk->named[k] >= sk->boneCount) sk->named[k] = 0xFFFFFFFFu;
      for (int k = 0; k < RAG_BONES; k++)
         if (sk->rag[k] >= sk->boneCount) sk->rag[0] = 0xFFFFFFFFu; // any missing: no ragdoll
      if (sk->boneCount > maxBones) maxBones = sk->boneCount;
   }
   for (uint32_t i = 0; i < a->animCount; i++) {
      NEED(40);
      ActAnim *an = &a->anims[i];
      an->skeleton = be32(p);
      an->kind = be32(p + 4);
      an->frames = be32(p + 8);
      an->fps = bef(p + 12);
      an->bones = be32(p + 16);
      an->partial = be32(p + 20);
      for (int k = 0; k < 4; k++) an->mask[k] = be32(p + 24 + k * 4);
      p += 40;
      uint32_t n = an->frames * an->bones;
      NEED(n * 20);
      an->rot = malloc(n * 8 + 4);
      an->trans = malloc(n * 12 + 4);
      if (!an->rot || !an->trans) { fail = "Out of memory for NPC animations"; goto done; }
      for (uint32_t k = 0; k < n; k++, p += 20) {
         for (int c = 0; c < 4; c++) an->rot[k * 4 + c] = (int16_t)((p[c * 2] << 8) | p[c * 2 + 1]);
         for (int c = 0; c < 3; c++) an->trans[k * 3 + c] = bef(p + 8 + c * 4);
      }
      an->duration = an->fps > 0 ? (an->frames > 1 ? an->frames - 1 : 1) / an->fps : 1.0f;
      if (an->skeleton >= a->skeletonCount) an->skeleton = 0;
   }
   for (uint32_t i = 0; i < a->textureCount; i++) {
      NEED(16);
      uint32_t alpha = be32(p), w = be32(p + 4), h = be32(p + 8), mips = be32(p + 12);
      p += 16;
      if (alpha & 0x80000000u) { // kept once in the shared store: its number
         NEED(4);
         if ((fail = texstore_upload(&a->textures[i], be32(p), (int)(alpha & 1), w, h, mips))) goto done;
         p += 4;
         continue;
      }
      uint32_t bytes = 0;
      for (uint32_t l = 0; l < mips; l++) bytes += bc_level_bytes(w, h, l, alpha ? 16 : 8);
      NEED(bytes);
      if ((fail = upload_bc_texture(&a->textures[i], GX2_SURFACE_DIM_TEXTURE_2D,
                                    alpha ? GX2_SURFACE_FORMAT_UNORM_BC3 : GX2_SURFACE_FORMAT_UNORM_BC1, w, h, 1, mips, p)))
         goto done;
      p += bytes;
   }
   static const uint8_t white[8] = {0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0};
   if ((fail = upload_bc_texture(&a->blank, GX2_SURFACE_DIM_TEXTURE_2D, GX2_SURFACE_FORMAT_UNORM_BC1, 4, 4, 1, 1, white)))
      goto done;
   for (uint32_t i = 0; i < a->partCount; i++) {
      NEED(32);
      ActPart *pt = &a->parts[i];
      pt->texture = be32(p);
      pt->alphaCutoff = bef(p + 4);
      pt->flags = be32(p + 8);
      pt->boneCount = be32(p + 12);
      pt->vertexOffset = be32(p + 16);
      pt->vertexCount = be32(p + 20);
      pt->indexOffset = be32(p + 24);
      pt->indexCount = be32(p + 28);
      p += 32;
      if (pt->boneCount > ACT_MAX_PART_BONES) { fail = "An NPC mesh has too many bones"; goto done; }
      NEED(pt->boneCount * 52);
      pt->bones = malloc(pt->boneCount * 4 + 4);
      pt->binds = malloc(pt->boneCount * 48 + 4);
      if (!pt->bones || !pt->binds) { fail = "Out of memory for NPCs"; goto done; }
      for (uint32_t b = 0; b < pt->boneCount; b++, p += 52) {
         pt->bones[b] = be32(p);
         if (pt->bones[b] >= maxBones) pt->bones[b] = 0;
         for (int k = 0; k < 12; k++) pt->binds[b * 12 + k] = bef(p + 4 + k * 4);
      }
      if (pt->vertexOffset + pt->vertexCount * VERTEX_SIZE > vertexBytes || pt->indexOffset + pt->indexCount * 2 > indexBytes) {
         fail = "An NPC mesh points outside its data";
         goto done;
      }
   }
   NEED(a->actorCount * 128);
   for (uint32_t i = 0; i < a->actorCount; i++, p += 128) {
      Actor *ac = &a->actors[i];
      for (int k = 0; k < 3; k++) ac->home[k] = ac->pos[k] = bef(p + k * 4);
      ac->heading = bef(p + 12);
      ac->scale = bef(p + 16);
      ac->skeleton = be32(p + 20);
      ac->firstPart = be32(p + 24);
      ac->partCount = be32(p + 28);
      for (int k = 0; k < ACT_ANIMS; k++) ac->anims[k] = be32(p + 32 + k * 4);
      ac->flags = be32(p + 96);
      ac->health = ac->maxHealth = bef(p + 100);
      ac->damage = bef(p + 104);
      ac->reference = be32(p + 108);
      ac->base = be32(p + 112);
      if (ac->flags & ACTF_HIDDEN) ac->hidden = 1;
      ac->team = (ac->flags & ACTF_CREATURE) ? TEAM_WILD : TEAM_NONE;
      ac->foe = -1;
      ac->overrideAnim = -1;
      ac->goal[3] = NAN;
      ac->radius = bef(p + 116) * ac->scale;
      ac->skin = be32(p + 120);
      ac->hair = be32(p + 124);
      if (!(ac->radius > 0.1f)) ac->radius = 135.0f * ac->scale;
      if (ac->skeleton >= a->skeletonCount) ac->skeleton = 0;
      for (int k = 0; k < ACT_ANIMS; k++)
         if (ac->anims[k] >= a->animCount) ac->anims[k] = 0;
      if (ac->firstPart + ac->partCount > a->partRefCount) ac->partCount = 0;
      if (!(ac->maxHealth > 0)) ac->health = ac->maxHealth = 70.0f;
      ac->seed = 0x2545F491u * (i + 1);
      ac->anim = ac->prevAnim = ac->anims[AN_IDLE];
      ac->animTime = rnd(&ac->seed) * 5.0f; // not everyone breathes in step
      ac->blend = 1.0f;
      ac->nextChange = 4.0f + rnd(&ac->seed) * 16.0f;
      ac->sinceSpoke = 30.0f;
      // Stand on the ground (Skyrim's positions are a little above it).
      float g = ground_under(t, o, ac->pos[0], ac->pos[2], ac->pos[1] + 0.5f);
      if (!isnan(g)) ac->pos[1] = ac->home[1] = g;
   }
   NEED(a->partRefCount * 4);
   for (uint32_t i = 0; i < a->partRefCount; i++, p += 4) {
      a->partRefs[i] = be32(p);
      if (a->partRefs[i] >= a->partCount) a->partRefs[i] = 0;
   }
   NEED(a->namedCount * 12);
   for (uint32_t i = 0; i < a->namedCount; i++, p += 12) {
      a->named[i].skeleton = be32(p);
      a->named[i].hash = be32(p + 4);
      a->named[i].anim = be32(p + 8);
      if (a->named[i].anim >= a->animCount) a->named[i].anim = 0;
   }
   NEED(vertexBytes + indexBytes);
   a->vertices.flags = GX2R_RESOURCE_BIND_VERTEX_BUFFER | GX2R_RESOURCE_USAGE_CPU_WRITE | GX2R_RESOURCE_USAGE_GPU_READ;
   a->vertices.elemSize = VERTEX_SIZE;
   a->vertices.elemCount = vertexBytes / VERTEX_SIZE ? vertexBytes / VERTEX_SIZE : 1;
   if (!GX2RCreateBuffer(&a->vertices)) { fail = "Out of memory for NPC meshes"; goto done; }
   memcpy(GX2RLockBufferEx(&a->vertices, 0), p, vertexBytes);
   gfx_unlock_buffer(&a->vertices);
   p += vertexBytes;
   a->indices = MEMAllocFromDefaultHeapEx(indexBytes ? indexBytes : 32, GX2_INDEX_BUFFER_ALIGNMENT);
   if (!a->indices) { fail = "Out of memory for NPC meshes"; goto done; }
   memcpy(a->indices, p, indexBytes);
   gfx_invalidate(GX2_INVALIDATE_MODE_CPU_ATTRIBUTE_BUFFER, a->indices, indexBytes);
   p += indexBytes;
   for (uint32_t i = 0; i < a->actorCount; i++) a->actors[i].day = -1;
   // Townsfolk's days (optional).
   if (p + 8 <= end && memcmp(p, "MCWS", 4) == 0) {
      uint32_t n = be32(p + 4);
      p += 8;
      a->days = calloc(n + 1, sizeof(ActDay));
      if (a->days) {
         for (uint32_t k = 0; k < n && p + 32 <= end; k++) {
            uint32_t actor = be32(p);
            ActDay *d = &a->days[a->dayCount];
            memcpy(d->hours, p + 4, 24);
            d->spotCount = be32(p + 28);
            p += 32;
            if (p + d->spotCount * 20 > end) break;
            d->spots = malloc(d->spotCount * sizeof(*d->spots) + 4);
            if (!d->spots) break;
            for (uint32_t s = 0; s < d->spotCount; s++, p += 20) {
               for (int c = 0; c < 4; c++) d->spots[s][c] = bef(p + c * 4);
               d->spots[s][4] = (float)be32(p + 16);
            }
            for (int h = 0; h < 24; h++)
               if (d->hours[h] != 255 && d->hours[h] >= d->spotCount) d->hours[h] = 255;
            if (actor < a->actorCount) {
               a->actors[actor].day = (int)a->dayCount;
               a->actors[actor].spot = -2; // not placed yet
            }
            a->dayCount++;
         }
      }
   }

   a->ringSlots = RING_SLOTS;
   a->ring = MEMAllocFromDefaultHeapEx(2 * RING_SLOTS * SLOT_BYTES, GX2_UNIFORM_BLOCK_ALIGNMENT);
   a->worldStride = maxBones * 12;
   a->world = malloc(a->worldStride * JOB_THREADS * sizeof(float)); // one scratch pose per core
   a->drawItems = malloc((a->actorCount + 1) * 16);
   if (!a->ring || !a->world || !a->drawItems) { fail = "Out of memory for NPCs"; goto done; }
   a->ringFrame = 0xFFFFFFFFu;
   a->loaded = 1;
   load_patrols(a, sdRoot, file, t, o);
#undef NEED
done:
   free(data);
   if (fail) {
      actors_free(a);
      return fail;
   }
   return NULL;
}

// ---------------------------------------------------------------------------------------
// Events: what people want to say.

void actors_say(Actors *a, int actor, SayCategory say)
{
   if (a->eventHead - a->eventTail >= 16) return;
   a->events[a->eventHead++ % 16] = (ActEvent){actor, say};
}

int actors_pop_event(Actors *a, ActEvent *out)
{
   if (a->eventTail == a->eventHead) return 0;
   *out = a->events[a->eventTail++ % 16];
   return 1;
}

// ---------------------------------------------------------------------------------------
// Behaviour

static void start_anim(Actor *ac, uint32_t anim)
{
   if (anim == ac->anim) return;
   ac->prevAnim = ac->anim;
   ac->prevTime = ac->animTime;
   ac->anim = anim;
   ac->animTime = 0.0f;
   ac->blend = 0.0f;
}

static void restart_anim(Actor *ac, uint32_t anim)
{
   if (anim == ac->anim) {
      ac->animTime = 0.0f;
      return;
   }
   start_anim(ac, anim);
}

static float wrap_angle(float a)
{
   while (a > 3.14159265f) a -= 6.2831853f;
   while (a < -3.14159265f) a += 6.2831853f;
   return a;
}

static void turn_towards(Actor *ac, float dx, float dz, float dt, float speed)
{
   float want = atan2f(dx, -dz); // heading: clockwise from north (-z)
   float d = wrap_angle(want - ac->heading);
   float step = speed * dt;
   ac->heading = wrap_angle(ac->heading + (d > step ? step : d < -step ? -step : d));
}

static float anim_length(const Actors *a, const Actor *ac, int slot)
{
   return a->anims[ac->anims[slot]].duration;
}

static void set_state(Actor *ac, ActState s)
{
   ac->state = s;
   ac->stateTime = 0.0f;
}

// Steps towards (or, with `away`, from) a point; returns the distance moved.
static float step_towards(Actor *ac, const Terrain *t, Objects *o, float tx, float tz, float speed, float dt, int away)
{
   float dx = tx - ac->pos[0], dz = tz - ac->pos[2];
   if (away) { dx = -dx; dz = -dz; }
   turn_towards(ac, dx, dz, dt, away ? COMBAT_TURN : TURN_SPEED * (speed > WALK_SPEED ? 2.0f : 1.0f));
   float fx = sinf(ac->heading), fz = -cosf(ac->heading);
   float step = speed * dt;
   float nx = ac->pos[0] + fx * step, nz = ac->pos[2] + fz * step;
   float g = ground_under(t, o, nx, nz, ac->pos[1]);
   if (isnan(g)) { // nowhere to stand there
      ac->stuckTime += dt * 4.0f;
      if (away) ac->heading = wrap_angle(ac->heading + 1.2f); // try another way
      return 0.0f;
   }
   float push[3] = {0, 0, 0};
   float knee[3] = {nx, g + 0.8f, nz};
   if (o) objects_push_sphere(o, knee, NPC_RADIUS, push);
   nx += push[0];
   nz += push[2];
   float moved = hypotf(nx - ac->pos[0], nz - ac->pos[2]);
   if (moved < step * 0.3f) {
      ac->stuckTime += dt;
      if (away && ac->stuckTime > 0.6f) ac->heading = wrap_angle(ac->heading + 1.5f);
   }
   ac->pos[0] = nx;
   ac->pos[2] = nz;
   float g2 = ground_under(t, o, nx, nz, ac->pos[1]);
   ac->pos[1] = isnan(g2) ? g : g2;
   return moved;
}

// A step that keeps the body facing as it is (circling a foe, reeling from a blow).
static void slide(Actor *ac, const Terrain *t, Objects *o, float dx, float dz)
{
   float nx = ac->pos[0] + dx, nz = ac->pos[2] + dz;
   float g = ground_under(t, o, nx, nz, ac->pos[1]);
   if (isnan(g) || g > ac->pos[1] + 0.6f || g < ac->pos[1] - 1.2f) return; // a wall or a drop
   float push[3] = {0, 0, 0};
   float knee[3] = {nx, g + 0.8f, nz};
   if (o) objects_push_sphere(o, knee, NPC_RADIUS, push);
   ac->pos[0] = nx + push[0];
   ac->pos[2] = nz + push[2];
   float g2 = ground_under(t, o, ac->pos[0], ac->pos[2], ac->pos[1]);
   ac->pos[1] = isnan(g2) ? g : g2;
}

// Walking a patrol: to each marker in turn, a pause there, then on (round a loop, or back the
// way they came). A wall in the way: a few steps to one side, then on again.
static void patrol(Actors *a, Actor *ac, const Terrain *t, Objects *o, float dt)
{
   const float *q = a->routePoints + (ac->route + (uint32_t)ac->routeAt) * 3;
   if (ac->state == ST_WALK) {
      float dx = q[0] - ac->pos[0], dz = q[2] - ac->pos[2];
      float dist = sqrtf(dx * dx + dz * dz);
      int stuck = ac->stuckTime > 3.0f || ac->stateTime > 90.0f;
      if (dist < 0.6f || stuck) {
         // There: a pause, now and then with a look around, then the next marker.
         int n = (int)ac->routeCount;
         if (ac->routeLoop) ac->routeAt = (ac->routeAt + 1) % n;
         else {
            if (ac->routeAt + ac->routeDir < 0 || ac->routeAt + ac->routeDir >= n) ac->routeDir = -ac->routeDir;
            ac->routeAt += ac->routeDir;
         }
         ac->stuckTime = 0.0f;
         ac->detourTime = 0.0f;
         if (rnd(&ac->seed) < 0.35f) {
            set_state(ac, ST_VARIATION);
            start_anim(ac, ac->anims[AN_VAR_A + (rng(&ac->seed) & 1)]);
            ac->speed = 3.0f + rnd(&ac->seed) * 5.0f;
         } else {
            set_state(ac, ST_IDLE);
            ac->nextChange = 1.0f + rnd(&ac->seed) * 5.0f;
            start_anim(ac, ac->anims[AN_IDLE]);
         }
         return;
      }
      float tx = q[0], tz = q[2];
      if (ac->detourTime > 0.0f) {
         // Sideways round whatever was in the way.
         ac->detourTime -= dt;
         float ang = atan2f(dx, -dz) + ac->detourSide;
         tx = ac->pos[0] + sinf(ang) * 3.0f;
         tz = ac->pos[2] - cosf(ang) * 3.0f;
      }
      float before = ac->stuckTime;
      step_towards(ac, t, o, tx, tz, WALK_SPEED, dt, 0);
      if (ac->stuckTime <= before) {
         ac->stuckTime = fmaxf(0.0f, ac->stuckTime - dt * 0.25f); // getting somewhere
      } else if (ac->detourTime <= 0.0f && ac->stuckTime > 0.6f) {
         ac->detourSide = ac->detourSide > 0.0f ? -1.2f : 1.2f; // the other side from last time
         ac->detourTime = 1.4f;
      }
      return;
   }
   if (ac->state == ST_VARIATION) {
      if (ac->stateTime >= ac->speed) {
         set_state(ac, ST_IDLE);
         ac->nextChange = 0.5f + rnd(&ac->seed) * 2.0f;
         start_anim(ac, ac->anims[AN_IDLE]);
      }
      return;
   }
   if (ac->stateTime < ac->nextChange) return;
   set_state(ac, ST_WALK);
   ac->stuckTime = 0.0f;
   memcpy(ac->target, q, 12);
   start_anim(ac, ac->anims[AN_WALK]);
}

static void peaceful(Actors *a, int i, const Terrain *t, Objects *o, const ActPlayer *pl, float dt)
{
   Actor *ac = &a->actors[i];
   if (ac->flags & ACTF_SITS) { // stays on the throne, even while talking
      if (ac->state != ST_IDLE) set_state(ac, ST_IDLE);
      start_anim(ac, ac->anims[AN_IDLE]);
      return;
   }
   float px = pl->feet[0] - ac->pos[0], pz = pl->feet[2] - ac->pos[2];
   float playerDist = sqrtf(px * px + pz * pz);
   if (ac->talking || (playerDist < 3.5f && fabsf(pl->feet[1] - ac->pos[1]) < 3.0f && !pl->dead)) {
      // The player is close (or talking to them): stop and look at them.
      if (ac->state == ST_WALK) {
         set_state(ac, ST_IDLE);
         ac->nextChange = 1.5f; // and on their way again soon after the player moves off
         start_anim(ac, ac->anims[AN_IDLE]);
      }
      turn_towards(ac, px, pz, dt, TURN_SPEED);
      return;
   }
   if (ac->routeCount >= 2 && (ac->flags & ACTF_WANDERS) && ac->day < 0) {
      patrol(a, ac, t, o, dt);
      return;
   }
   if (ac->state == ST_WALK) {
      float dx = ac->target[0] - ac->pos[0], dz = ac->target[2] - ac->pos[2];
      float dist = sqrtf(dx * dx + dz * dz);
      if (dist < 0.3f || ac->stateTime > 20.0f || ac->stuckTime > 1.2f) {
         set_state(ac, ST_IDLE);
         ac->stuckTime = 0.0f;
         ac->nextChange = 3.0f + rnd(&ac->seed) * 9.0f;
         start_anim(ac, ac->anims[AN_IDLE]);
         return;
      }
      step_towards(ac, t, o, ac->target[0], ac->target[2], WALK_SPEED, dt, 0);
      return;
   }
   if (ac->state == ST_VARIATION) { // an idle variation for a while
      if (ac->stateTime >= ac->speed) {
         set_state(ac, ST_IDLE);
         ac->nextChange = 3.0f + rnd(&ac->seed) * 8.0f;
         start_anim(ac, ac->anims[AN_IDLE]);
      }
      return;
   }
   if (ac->stateTime < ac->nextChange) return;
   ac->stateTime = 0.0f;
   float r = rnd(&ac->seed);
   if (r < 0.65f && (ac->flags & ACTF_WANDERS)) {
      // A stroll to somewhere near home.
      float radius = ac->wanderRadius > 1.6f ? ac->wanderRadius : WANDER_RADIUS;
      float ang = rnd(&ac->seed) * 6.2831853f, len = 1.5f + rnd(&ac->seed) * (radius - 1.5f);
      ac->target[0] = ac->home[0] + cosf(ang) * len;
      ac->target[1] = ac->home[1];
      ac->target[2] = ac->home[2] + sinf(ang) * len;
      set_state(ac, ST_WALK);
      ac->stuckTime = 0.0f;
      start_anim(ac, ac->anims[AN_WALK]);
   } else if (r < 0.85f) {
      set_state(ac, ST_VARIATION);
      start_anim(ac, ac->anims[AN_VAR_A + (rng(&ac->seed) & 1)]);
      ac->speed = 6.0f; // seconds to keep it up
   } else {
      ac->nextChange = 4.0f + rnd(&ac->seed) * 10.0f;
   }
}

static void hurt_by(Actors *a, int i, float damage, int kind, int attacker);

// Whom a fighter goes for: the player (-1) or another actor, picked again now and then.
// Returns 0 when there is no one left to fight.
static int choose_foe(Actors *a, int i, const ActPlayer *pl, float dt)
{
   Actor *ac = &a->actors[i];
   ac->foeCheck -= dt;
   int keep = ac->foe >= 0 && (uint32_t)ac->foe < a->actorCount && a->actors[ac->foe].state != ST_DEAD && !a->actors[ac->foe].hidden &&
              a->actors[ac->foe].state != ST_BLEEDOUT;
   if (ac->foe < 0 && ac->team != TEAM_PLAYER && !pl->dead) keep = 1;
   if (keep && ac->foeCheck > 0.0f) return 1;
   ac->foeCheck = 0.8f;
   float best = 26.0f;
   int who = -2;
   if (ac->team != TEAM_PLAYER && !pl->dead) {
      best = hypotf(pl->feet[0] - ac->pos[0], pl->feet[2] - ac->pos[2]);
      who = -1;
   }
   for (uint32_t k = 0; k < a->actorCount; k++) {
      const Actor *o = &a->actors[k];
      if ((int)k == i || o->hidden || o->state == ST_DEAD || o->state == ST_BLEEDOUT) continue;
      int enemy = ac->team == TEAM_PLAYER ? (o->team == TEAM_ENEMY || (o->hostile && o->team != TEAM_PLAYER && o->team != TEAM_NONE))
                                          : o->team == TEAM_PLAYER;
      if (!enemy) continue;
      float d = hypotf(o->pos[0] - ac->pos[0], o->pos[2] - ac->pos[2]);
      if (d < best) {
         best = d;
         who = (int)k;
      }
   }
   if (who == -2) return 0;
   ac->foe = who;
   return 1;
}

// Fighting: draw, close in, swing. Returns damage dealt to the player.
static float fight(Actors *a, int i, const Terrain *t, Objects *o, const ActPlayer *pl, float dt)
{
   Actor *ac = &a->actors[i];
   if (!choose_foe(a, i, pl, dt)) {
      // Nobody left: allies put their weapons away and go back to what the quest had them do.
      ac->hostile = 0;
      ac->weaponOut = 0;
      ac->foe = -1;
      set_state(ac, ST_IDLE);
      start_anim(ac, ac->anims[AN_IDLE]);
      return 0.0f;
   }
   const float *at = ac->foe >= 0 ? a->actors[ac->foe].pos : pl->feet;
   float px = at[0] - ac->pos[0], pz = at[2] - ac->pos[2];
   float dist = sqrtf(px * px + pz * pz);
   float damage = 0.0f;
   float reach = REACH + (ac->radius > 4.0f ? ac->radius * 0.25f : 0.0f) + (ac->foe >= 0 ? NPC_RADIUS : 0.0f);
   if (ac->foe < 0 && (pl->dead || dist > GIVE_UP_DISTANCE)) {
      ac->hostile = 0;
      ac->weaponOut = 0;
      set_state(ac, ST_WALK);
      memcpy(ac->target, ac->home, sizeof(ac->target));
      start_anim(ac, ac->anims[AN_WALK]);
      if (!pl->dead) actors_say(a, i, SAY_CALM);
      return 0.0f;
   }
   ac->attackCooldown -= dt;
   if (!ac->weaponOut) {
      // Draw the weapon first (it appears in the hand halfway through).
      if (ac->anim != ac->anims[AN_DRAW]) {
         start_anim(ac, ac->anims[AN_DRAW]);
         ac->swingTime = 0.0f;
      }
      turn_towards(ac, px, pz, dt, COMBAT_TURN);
      ac->swingTime += dt;
      if (ac->swingTime > anim_length(a, ac, AN_DRAW) * 0.45f) {
         ac->weaponOut = 1;
         start_anim(ac, ac->anims[AN_COMBAT_IDLE]);
      }
      return 0.0f;
   }
   int swinging = ac->anim == ac->anims[AN_ATTACK] || ac->anim == ac->anims[AN_POWER];
   if (swinging) {
      turn_towards(ac, px, pz, dt, COMBAT_TURN * 0.5f);
      float len = anim_length(a, ac, ac->swingPower ? AN_POWER : AN_ATTACK);
      // The blow lands a little under halfway through the swing.
      if (!ac->swingHit && ac->animTime > len * 0.42f) {
         ac->swingHit = 1;
         float fx = sinf(ac->heading), fz = -cosf(ac->heading);
         float facing = dist > 1e-3f ? (fx * px + fz * pz) / dist : 1.0f;
         float dmg = ac->damage * (ac->swingPower ? 2.0f : 1.0f);
         if (ac->foe < 0) {
            if (dist < reach + 0.35f && facing > 0.4f && fabsf(pl->feet[1] - ac->pos[1]) < 2.0f && !pl->flying) damage = dmg;
         } else if (dist < reach + 0.35f && facing > 0.3f) {
            hurt_by(a, ac->foe, dmg * 0.6f, ac->swingPower ? DMG_POWER : 0, i); // NPC fights take a little longer
         }
      }
      if (ac->animTime >= len) {
         start_anim(ac, ac->anims[AN_COMBAT_IDLE]);
         ac->attackCooldown = 0.7f + rnd(&ac->seed) * 1.1f;
         // Sometimes they raise their guard after a swing.
         if (ac->radius < 4.0f && ac->anims[AN_BLOCK] != ac->anims[AN_IDLE] && rnd(&ac->seed) < 0.25f) ac->blockTime = 0.6f + rnd(&ac->seed) * 0.6f;
      }
      return damage;
   }
   if (dist > reach) {
      ac->blockTime = 0.0f; // no guard while closing in
      float speed = dist > 4.0f ? RUN_SPEED : WALK_SPEED;
      start_anim(ac, ac->anims[dist > 4.0f ? AN_RUN : AN_COMBAT_WALK]);
      step_towards(ac, t, o, at[0], at[2], speed, dt, 0);
      return 0.0f;
   }
   turn_towards(ac, px, pz, dt, COMBAT_TURN);
   // Guard up for a moment (Skyrim's fighters block as often as they swing).
   if (ac->blockTime > 0.0f) {
      ac->blockTime -= dt;
      start_anim(ac, ac->anims[ac->anims[AN_BLOCK] != ac->anims[AN_IDLE] ? AN_BLOCK : AN_COMBAT_IDLE]);
      return 0.0f;
   }
   // Between swings they circle the foe a little, sidestepping, instead of standing still.
   if (ac->attackCooldown > 0.35f && ac->radius < 4.0f && dist > 0.6f) {
      if ((ac->strafeTime -= dt) <= 0.0f) {
         ac->strafeDir = rnd(&ac->seed) < 0.5f ? -1.0f : 1.0f;
         if (rnd(&ac->seed) < 0.3f) ac->strafeDir = 0.0f;
         ac->strafeTime = 0.8f + rnd(&ac->seed) * 1.2f;
      }
      if (ac->strafeDir != 0.0f) {
         float side[2] = {-pz / dist * ac->strafeDir, px / dist * ac->strafeDir};
         float keep = (dist - reach * 0.85f) * 0.8f; // drift back to just inside reach
         slide(ac, t, o, (side[0] * WALK_SPEED * 0.8f + px / dist * keep) * dt, (side[1] * WALK_SPEED * 0.8f + pz / dist * keep) * dt);
         start_anim(ac, ac->anims[AN_COMBAT_WALK]);
         return 0.0f;
      }
   }
   start_anim(ac, ac->anims[AN_COMBAT_IDLE]);
   if (ac->attackCooldown <= 0.0f) {
      ac->swingPower = rnd(&ac->seed) < 0.2f;
      ac->swingHit = 0;
      restart_anim(ac, ac->anims[ac->swingPower ? AN_POWER : AN_ATTACK]);
      if (rnd(&ac->seed) < 0.35f) actors_say(a, i, ac->swingPower ? SAY_POWER : SAY_ATTACK);
   }
   return 0.0f;
}

static void flee(Actors *a, int i, const Terrain *t, Objects *o, const ActPlayer *pl, float dt)
{
   Actor *ac = &a->actors[i];
   float px = pl->feet[0] - ac->pos[0], pz = pl->feet[2] - ac->pos[2];
   float dist = sqrtf(px * px + pz * pz);
   if (ac->state == ST_FLEE) {
      start_anim(ac, ac->anims[AN_RUN]);
      step_towards(ac, t, o, pl->feet[0], pl->feet[2], RUN_SPEED, dt, 1);
      if (ac->stateTime > 9.0f || dist > 40.0f) {
         set_state(ac, ST_COWER);
         start_anim(ac, ac->anims[AN_COWER]);
      }
      return;
   }
   // Cowering: get up again once the player is far away or has calmed down.
   if ((dist > 25.0f && ac->stateTime > 8.0f) || ac->stateTime > 40.0f) {
      set_state(ac, ST_WALK);
      memcpy(ac->target, ac->home, sizeof(ac->target));
      ac->stuckTime = 0.0f;
      start_anim(ac, ac->anims[AN_WALK]);
   } else if (dist < 3.0f && ac->stateTime > 2.0f) {
      set_state(ac, ST_FLEE); // the player came after them
   }
}

static void alarm_guards(Actors *a, int victim)
{
   const float *at = a->actors[victim].pos;
   int shouted = 0;
   for (uint32_t i = 0; i < a->actorCount; i++) {
      Actor *g = &a->actors[i];
      if (g->state == ST_DEAD || g->hostile) continue;
      float d = hypotf(g->pos[0] - at[0], g->pos[2] - at[2]);
      if ((g->flags & ACTF_GUARD) && d < ALARM_RADIUS) {
         g->hostile = 1;
         g->talking = 0;
         set_state(g, ST_COMBAT);
         if (!shouted) {
            actors_say(a, (int)i, SAY_ALARM);
            shouted = 1;
         }
      } else if (!(g->flags & ACTF_FIGHTS) && d < 12.0f && (int)i != victim && g->state != ST_FLEE && g->state != ST_COWER) {
         set_state(g, ST_FLEE);
      }
   }
}


// ---------------------------------------------------------------------------------------
// Ragdolls

static void pose_actor(const Actors *a, const Actor *ac, float *world);

// The links that hold a body together: (point, point), joints first, then braces that keep the
// chest and hips from folding.
static const uint8_t kRagLinks[][2] = {
   {0, 1}, {1, 2}, {1, 3}, {3, 4}, {4, 5}, {1, 6}, {6, 7}, {7, 8},
   {0, 9}, {9, 10}, {10, 11}, {0, 12}, {12, 13}, {13, 14},
   {3, 6}, {9, 12}, {0, 3}, {0, 6}, {1, 9}, {1, 12}, {2, 3}, {2, 6}, {3, 9}, {6, 12},
};
#define RAG_LINKS (int)(sizeof(kRagLinks) / sizeof(kRagLinks[0]))

// Character space (Creation units) <-> the world (render units), for an actor at rest.
static void char_to_world(const Actor *ac, const float c[3], float w[3])
{
   float s = ac->scale, ch = cosf(ac->heading), sh = sinf(ac->heading);
   w[0] = s * ch * c[0] + s * sh * c[1] + ac->pos[0];
   w[1] = s * c[2] + ac->pos[1];
   w[2] = s * sh * c[0] - s * ch * c[1] + ac->pos[2];
}

static void world_to_char(const Actor *ac, const float w[3], float c[3])
{
   float s = ac->scale > 1e-6f ? ac->scale : 1.0f, ch = cosf(ac->heading), sh = sinf(ac->heading);
   float x = (w[0] - ac->pos[0]) / s, y = (w[1] - ac->pos[1]) / s, z = (w[2] - ac->pos[2]) / s;
   c[0] = ch * x + sh * z;
   c[1] = sh * x - ch * z;
   c[2] = y;
}

// A killed person goes limp from the pose they died in, pushed by the blow.
static void start_ragdoll(Actors *a, Actor *ac, float blow)
{
   const ActSkeleton *sk = &a->skeletons[ac->skeleton];
   if (ac->rag || sk->rag[0] == 0xFFFFFFFFu) return; // (draugr have a person's bones; beasts do not)
   Ragdoll *r = calloc(1, sizeof(Ragdoll));
   float *bind = malloc(sk->boneCount * 12 * sizeof(float));
   if (!r || !bind) {
      free(r);
      free(bind);
      return;
   }
   pose_actor(a, ac, bind); // (ac->rag still NULL: the animated pose)
   r->bind = bind;
   // Thrown back from where they faced, harder by a heavier blow.
   float push = 1.2f + fminf(blow, 40.0f) * 0.05f;
   float back[3] = {-sinf(ac->heading) * push, 0.8f, cosf(ac->heading) * push};
   const float dt = 1.0f / 60.0f;
   for (int k = 0; k < RAG_BONES; k++) {
      const float *m = bind + sk->rag[k] * 12;
      float c[3] = {m[3], m[7], m[11]};
      memcpy(r->cap[k], c, 12);
      char_to_world(ac, c, r->p[k]);
      for (int j = 0; j < 3; j++) r->q[k][j] = r->p[k][j] - back[j] * dt * (k == 0 || k == 9 || k == 12 ? 0.6f : 1.0f);
   }
   for (int l = 0; l < RAG_LINKS; l++) {
      const float *pa = r->p[kRagLinks[l][0]], *pb = r->p[kRagLinks[l][1]];
      r->rest[l] = sqrtf((pa[0] - pb[0]) * (pa[0] - pb[0]) + (pa[1] - pb[1]) * (pa[1] - pb[1]) + (pa[2] - pb[2]) * (pa[2] - pb[2]));
   }
   ac->rag = r;
}

static void ragdoll_step(Actors *a, Actor *ac, const Terrain *t, Objects *o, float dt)
{
   Ragdoll *r = ac->rag;
   if (dt > 1.0f / 20.0f) dt = 1.0f / 20.0f;
   r->time += dt;
   const int sub = 2;
   float h = dt / sub, moved = 0.0f;
   for (int s = 0; s < sub; s++) {
      for (int k = 0; k < RAG_BONES; k++) {
         float *p = r->p[k], *q = r->q[k];
         for (int j = 0; j < 3; j++) {
            float v = (p[j] - q[j]) * 0.995f;
            q[j] = p[j];
            p[j] += v;
         }
         p[1] -= 28.0f * h * h;
      }
      for (int it = 0; it < 6; it++) {
         for (int l = 0; l < RAG_LINKS; l++) {
            float *pa = r->p[kRagLinks[l][0]], *pb = r->p[kRagLinks[l][1]];
            float d[3] = {pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]};
            float len = sqrtf(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]);
            if (len < 1e-5f) continue;
            float f = (len - r->rest[l]) / len * 0.5f;
            for (int j = 0; j < 3; j++) {
               pa[j] += d[j] * f;
               pb[j] -= d[j] * f;
            }
         }
         // The ground (and whatever it fell on): no point below it; touching it drags.
         for (int k = 0; k < RAG_BONES; k++) {
            float *p = r->p[k], *q = r->q[k];
            float g = ground_under(t, o, p[0], p[2], p[1] + 0.4f);
            if (isnan(g)) g = ac->pos[1] - 0.05f;
            const float radius = 0.1f;
            if (p[1] < g + radius) {
               p[1] = g + radius;
               q[0] += (p[0] - q[0]) * 0.35f;
               q[2] += (p[2] - q[2]) * 0.35f;
               if (q[1] < p[1]) q[1] = p[1];
            }
         }
      }
   }
   for (int k = 0; k < RAG_BONES; k++)
      for (int j = 0; j < 3; j++) moved = fmaxf(moved, fabsf(r->p[k][j] - r->q[k][j]));
   r->still = moved < 0.002f ? r->still + dt : 0.0f;
   if (r->still > 0.6f || r->time > 6.0f) r->settled = 1;
}

// 3x3 helpers (row-major).
static void frame3(const float a[3], const float b[3], float m[9])
{
   // Columns: x along a, y the part of b square to a, z = x cross y.
   float la = sqrtf(a[0] * a[0] + a[1] * a[1] + a[2] * a[2]) + 1e-9f;
   float x[3] = {a[0] / la, a[1] / la, a[2] / la};
   float dp = b[0] * x[0] + b[1] * x[1] + b[2] * x[2];
   float y[3] = {b[0] - x[0] * dp, b[1] - x[1] * dp, b[2] - x[2] * dp};
   float ly = sqrtf(y[0] * y[0] + y[1] * y[1] + y[2] * y[2]) + 1e-9f;
   for (int j = 0; j < 3; j++) y[j] /= ly;
   float z[3] = {x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]};
   for (int r = 0; r < 3; r++) {
      m[r * 3 + 0] = x[r];
      m[r * 3 + 1] = y[r];
      m[r * 3 + 2] = z[r];
   }
}

// The rotation taking unit-ish direction a to b (the shortest turn).
static void turn3(const float a[3], const float b[3], float m[9])
{
   float la = sqrtf(a[0] * a[0] + a[1] * a[1] + a[2] * a[2]) + 1e-9f, lb = sqrtf(b[0] * b[0] + b[1] * b[1] + b[2] * b[2]) + 1e-9f;
   float u[3] = {a[0] / la, a[1] / la, a[2] / la}, v[3] = {b[0] / lb, b[1] / lb, b[2] / lb};
   float c = u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
   float k[3] = {u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]};
   if (c < -0.9999f) { // opposite: half a turn about any square axis
      float ax[3] = {fabsf(u[0]) < 0.9f ? 1.0f : 0.0f, fabsf(u[0]) < 0.9f ? 0.0f : 1.0f, 0.0f};
      float w[3] = {u[1] * ax[2] - u[2] * ax[1], u[2] * ax[0] - u[0] * ax[2], u[0] * ax[1] - u[1] * ax[0]};
      float lw = sqrtf(w[0] * w[0] + w[1] * w[1] + w[2] * w[2]) + 1e-9f;
      for (int j = 0; j < 3; j++) w[j] /= lw;
      for (int r = 0; r < 3; r++)
         for (int col = 0; col < 3; col++) m[r * 3 + col] = 2.0f * w[r] * w[col] - (r == col ? 1.0f : 0.0f);
      return;
   }
   float f = 1.0f / (1.0f + c);
   const float K[9] = {0, -k[2], k[1], k[2], 0, -k[0], -k[1], k[0], 0};
   for (int r = 0; r < 3; r++)
      for (int col = 0; col < 3; col++) {
         float kk = 0.0f;
         for (int j = 0; j < 3; j++) kk += K[r * 3 + j] * K[j * 3 + col];
         m[r * 3 + col] = (r == col ? 1.0f : 0.0f) + K[r * 3 + col] + kk * f;
      }
}

static void mul3(const float a[9], const float b[9], float out[9])
{
   for (int r = 0; r < 3; r++)
      for (int c = 0; c < 3; c++) out[r * 3 + c] = a[r * 3] * b[c] + a[r * 3 + 1] * b[3 + c] + a[r * 3 + 2] * b[6 + c];
}

// The pose from the falling points: each part of the body turned and moved as its points went.
static void ragdoll_pose(const Actors *a, const Actor *ac, float *world)
{
   const Ragdoll *r = ac->rag;
   const ActSkeleton *sk = &a->skeletons[ac->skeleton];
   float now[RAG_BONES][3];
   for (int k = 0; k < RAG_BONES; k++) world_to_char(ac, r->p[k], now[k]);
   // Per driving point: rotation (3x3) and where it is now.
   float rot[RAG_BONES][9];
   #define SUB(o, x, y) float o[3] = {x[0] - y[0], x[1] - y[1], x[2] - y[2]}
   {
      // The hips and the chest: whole frames (up the spine, across the hips or shoulders).
      SUB(a0, r->cap[1], r->cap[0]); SUB(b0, r->cap[12], r->cap[9]);
      SUB(a1, now[1], now[0]); SUB(b1, now[12], now[9]);
      float f0[9], f1[9], f0t[9];
      frame3(a0, b0, f0);
      frame3(a1, b1, f1);
      for (int i = 0; i < 3; i++) for (int j = 0; j < 3; j++) f0t[i * 3 + j] = f0[j * 3 + i];
      mul3(f1, f0t, rot[0]);
      SUB(c0, r->cap[2], r->cap[1]); SUB(d0, r->cap[6], r->cap[3]);
      SUB(c1, now[2], now[1]); SUB(d1, now[6], now[3]);
      frame3(c0, d0, f0);
      frame3(c1, d1, f1);
      for (int i = 0; i < 3; i++) for (int j = 0; j < 3; j++) f0t[i * 3 + j] = f0[j * 3 + i];
      mul3(f1, f0t, rot[1]);
   }
   // The limbs: each turned from where it pointed to where it points.
   static const int8_t limb[][2] = {{3, 4}, {4, 5}, {6, 7}, {7, 8}, {9, 10}, {10, 11}, {12, 13}, {13, 14}};
   for (int l = 0; l < 8; l++) {
      int k = limb[l][0], c = limb[l][1];
      SUB(u, r->cap[c], r->cap[k]);
      SUB(v, now[c], now[k]);
      turn3(u, v, rot[k]);
   }
   #undef SUB
   // The ends (head, hands, feet) go with what holds them.
   static const int8_t heldBy[RAG_BONES] = {0, 1, 1, 3, 4, 4, 6, 7, 7, 9, 10, 10, 12, 13, 13};
   // Which point drives each bone: the nearest of its own or its ancestors' that is a point.
   int8_t driver[256];
   uint32_t n = sk->boneCount < 256 ? sk->boneCount : 256;
   for (uint32_t b = 0; b < n; b++) {
      int8_t d = -1;
      for (int k = 0; k < RAG_BONES; k++)
         if (sk->rag[k] == b) d = (int8_t)k;
      if (d < 0) d = sk->bones[b].parent >= 0 && (uint32_t)sk->bones[b].parent < b ? driver[sk->bones[b].parent] : 0;
      driver[b] = d;
   }
   for (uint32_t b = 0; b < sk->boneCount; b++) {
      int k = b < 256 ? driver[b] : 0;
      int held = heldBy[k];
      // Ends move rigidly with their holder, about the holder's point.
      int pivot = held;
      const float *R = rot[held];
      const float *m = r->bind + b * 12;
      float *out = world + b * 12;
      for (int row = 0; row < 3; row++) {
         for (int col = 0; col < 3; col++)
            out[row * 4 + col] = R[row * 3] * m[col] + R[row * 3 + 1] * m[4 + col] + R[row * 3 + 2] * m[8 + col];
         float rel0 = m[3] - r->cap[pivot][0], rel1 = m[7] - r->cap[pivot][1], rel2 = m[11] - r->cap[pivot][2];
         out[row * 4 + 3] = R[row * 3] * rel0 + R[row * 3 + 1] * rel1 + R[row * 3 + 2] * rel2 + now[pivot][row];
      }
   }
}

// Damage to actor i from `attacker` (-1: the player; ATTACKER_WORLD: fire, a falling tower, a
// dragon's fireball, which nobody holds a grudge against).
#define ATTACKER_WORLD (-2)
static void hurt_by(Actors *a, int i, float damage, int kind, int attacker)
{
   Actor *ac = &a->actors[i];
   if (ac->hidden || ac->state == ST_DEAD || (ac->flags & ACTF_CHILD)) return; // Skyrim's children cannot be harmed
   if (ac->state == ST_BLEEDOUT) return;
   // The player's friends shrug off a stray blow from the player.
   if (attacker == -1 && ac->team == TEAM_PLAYER) {
      ac->hitFlash = 0.25f;
      return;
   }
   int wasCalm = !ac->hostile && ac->state != ST_FLEE && ac->state != ST_COWER;
   ac->health -= damage;
   ac->hitFlash = 0.25f;
   ac->talking = 0;
   if (attacker == -1) {
      a->struck = i + 1;
      a->struckAge = 0.0f;
   }
   if (kind & DMG_FIRE) ac->burn = 2.0f;
   if (kind & DMG_FROST) ac->chill = 3.0f;
   if (ac->health <= 0.0f) {
      if (ac->flags & ACTF_ESSENTIAL) {
         ac->health = 0.0f;
         set_state(ac, ST_BLEEDOUT);
         start_anim(ac, ac->anims[AN_BLEEDOUT]);
         actors_say(a, i, SAY_BLEEDOUT);
      } else {
         ac->health = 0.0f;
         ac->hostile = 0;
         set_state(ac, ST_DEAD);
         restart_anim(ac, ac->anims[AN_DEATH]);
         start_ragdoll(a, ac, damage);
         actors_say(a, i, SAY_DEATH);
      }
      if (wasCalm && attacker == -1 && ac->team == TEAM_NONE) alarm_guards(a, i);
      return;
   }
   if (attacker == ATTACKER_WORLD) {
      // Burnt by the dragon's fire: nobody to blame. Townsfolk run; soldiers carry on.
      if (!(ac->flags & ACTF_FIGHTS) && ac->state != ST_FLEE && !ac->scripted) set_state(ac, ST_FLEE);
   } else if (ac->flags & ACTF_FIGHTS) {
      ac->hostile = 1;
      if (attacker >= 0) ac->foe = attacker; // fight back whoever hit them
      else if (ac->team != TEAM_PLAYER) ac->foe = -1;
      if (ac->state != ST_COMBAT && ac->state != ST_STAGGER) set_state(ac, ST_COMBAT);
   } else if (ac->state != ST_FLEE) {
      set_state(ac, ST_FLEE);
      actors_say(a, i, SAY_FLEE);
   }
   if (wasCalm && attacker == -1 && ac->team == TEAM_NONE) alarm_guards(a, i);
   // Heavy blows stagger; ordinary ones sometimes. Dragons are not staggered by a sword.
   float chance = (kind & DMG_POWER) ? 1.0f : (kind & (DMG_SPELL | DMG_BLOCKED)) ? 0.0f : 0.3f;
   if (ac->radius > 6.0f) chance = 0.0f;
   if (rnd(&ac->seed) < chance && ac->state != ST_STAGGER) {
      ac->resume = ac->state;
      set_state(ac, ST_STAGGER);
      restart_anim(ac, ac->anims[AN_STAGGER]);
   }
   if (!(kind & DMG_SPELL) || rnd(&ac->seed) < 0.05f) actors_say(a, i, SAY_HIT);
}

static void hurt(Actors *a, int i, float damage, int kind) { hurt_by(a, i, damage, kind, -1); }

void actors_hurt(Actors *a, int i, float damage, int kind)
{
   if (i >= 0 && (uint32_t)i < a->actorCount) hurt(a, i, damage, kind);
}

void actors_hurt_by_world(Actors *a, int i, float damage, int kind)
{
   if (i >= 0 && (uint32_t)i < a->actorCount) hurt_by(a, i, damage, kind, ATTACKER_WORLD);
}

static void scripted(Actors *a, int i, const Terrain *t, Objects *o, const ActPlayer *pl, float dt);
static void fly_update(Actors *a, Actor *ac, float dt);

float actors_update(Actors *a, const Terrain *t, Objects *o, const float cam[3], const ActPlayer *pl, float dt, float push[3])
{
   if (!a->loaded) return 0.0f;
   float damage = 0.0f;
   a->struckAge += dt;
   const float frameDt = dt;
   for (uint32_t i = 0; i < a->actorCount; i++) {
      Actor *ac = &a->actors[i];
      // Frost slows them: their whole round (moving, swinging, their animation) at half pace.
      dt = frameDt;
      if (ac->chill > 0.0f) {
         ac->chill -= frameDt;
         if (ac->state != ST_DEAD) dt = frameDt * 0.55f;
      }
      if (ac->hidden) continue;
      float dx = ac->pos[0] - cam[0], dz = ac->pos[2] - cam[2];
      float dist = sqrtf(dx * dx + dz * dz);
      ac->sinceSpoke += dt;
      if (dist > ANIMATE_DISTANCE && !ac->hostile && !ac->scripted) continue;
      if (ac->scriptMode == SCR_FLY && ac->scripted) { // a dragon in the air
         ac->stateTime += dt;
         fly_update(a, ac, dt);
         ac->animTime += dt;
         ac->prevTime += dt;
         if (ac->blend < 1.0f) ac->blend = fminf(1.0f, ac->blend + dt / BLEND_TIME);
         continue;
      }
      ac->stateTime += dt;
      if (ac->hitFlash > 0) ac->hitFlash -= dt;
      if (ac->state != ST_DEAD && (fabsf(ac->knock[0]) + fabsf(ac->knock[1])) > 0.02f) {
         // Reeling from a blow: pushed back, the push fading quickly.
         slide(ac, t, o, ac->knock[0] * dt, ac->knock[1] * dt);
         float fade = fmaxf(0.0f, 1.0f - dt * 7.0f);
         ac->knock[0] *= fade;
         ac->knock[1] *= fade;
      }
      if (ac->burn > 0) {
         ac->burn -= dt;
         if (ac->state != ST_DEAD) hurt_by(a, (int)i, 4.0f * dt, DMG_FIRE, ATTACKER_WORLD); // burning keeps hurting a little
      }
      switch (ac->state) {
      case ST_DEAD:
         if (ac->rag && !ac->rag->settled) ragdoll_step(a, ac, t, o, dt);
         break;
      case ST_BLEEDOUT:
         if (ac->stateTime > BLEEDOUT_TIME) {
            ac->health = ac->maxHealth * 0.3f;
            set_state(ac, ac->hostile ? ST_COMBAT : ST_IDLE);
            start_anim(ac, ac->anims[ac->hostile ? AN_COMBAT_IDLE : AN_IDLE]);
         }
         break;
      case ST_STAGGER:
         if (ac->animTime >= anim_length(a, ac, AN_STAGGER)) {
            set_state(ac, ac->resume == ST_STAGGER ? ST_IDLE : ac->resume);
            start_anim(ac, ac->anims[ac->state == ST_COMBAT ? AN_COMBAT_IDLE : ac->state == ST_FLEE ? AN_RUN : AN_IDLE]);
         }
         break;
      case ST_COMBAT:
         if (!ac->hostile) {
            set_state(ac, ST_IDLE);
            start_anim(ac, ac->anims[AN_IDLE]);
            break;
         }
         damage += fight(a, (int)i, t, o, pl, dt);
         break;
      case ST_FLEE:
      case ST_COWER:
         flee(a, (int)i, t, o, pl, dt);
         break;
      default:
         if (ac->weaponOut && !ac->hostile) ac->weaponOut = 0;
         // The player's friends join in when enemies come near.
         if (ac->team == TEAM_PLAYER && (ac->flags & ACTF_FIGHTS) && ac->scriptMode != SCR_HELD) {
            ac->foeCheck -= dt;
            if (ac->foeCheck <= 0.0f) {
               ac->foeCheck = 0.6f;
               if (choose_foe(a, (int)i, pl, 1.0f)) {
                  ac->hostile = 1;
                  set_state(ac, ST_COMBAT);
                  break;
               }
            }
         }
         // Bandits and wild animals attack when they notice the player (a sleeping bear only
         // when you are almost on top of her).
         if ((ac->flags & ACTF_AGGRESSIVE) && (ac->flags & ACTF_FIGHTS) && !ac->hostile && !ac->hidden && !pl->dead && !pl->peace &&
             ac->team != TEAM_PLAYER && (!ac->scripted || (ac->flags & ACTF_CREATURE)) && ac->scriptMode != SCR_HELD) {
            float sx = pl->feet[0] - ac->pos[0], sz = pl->feet[2] - ac->pos[2];
            float sense = ac->overrideAnim >= 0 ? 4.5f : 13.0f;
            if (sx * sx + sz * sz < sense * sense && fabsf(pl->feet[1] - ac->pos[1]) < 4.0f) {
               ac->hostile = 1;
               ac->team = TEAM_ENEMY;
               ac->foe = -1;
               ac->overrideAnim = -1; // up from her sleep
               actors_say(a, (int)i, SAY_ALARM);
            }
         }
         if (ac->hostile && (ac->flags & ACTF_FIGHTS)) {
            set_state(ac, ST_COMBAT);
            break;
         }
         if (ac->scripted) scripted(a, (int)i, t, o, pl, dt);
         else peaceful(a, (int)i, t, o, pl, dt);
         break;
      }
      ac->animTime += dt;
      ac->prevTime += dt;
      if (ac->blend < 1.0f) {
         ac->blend += dt / BLEND_TIME;
         if (ac->blend > 1.0f) ac->blend = 1.0f;
      }
      // Make room: the player cannot walk through people (the fallen are stepped over).
      if (ac->state == ST_DEAD || pl->dead || pl->ghost || ac->scriptMode == SCR_HELD) continue;
      float ex = pl->feet[0] + push[0] - ac->pos[0], ez = pl->feet[2] + push[2] - ac->pos[2];
      float d = sqrtf(ex * ex + ez * ez), reach = (ac->radius > 3.0f ? ac->radius * 0.3f : NPC_RADIUS) + 0.45f;
      if (d < reach && fabsf(pl->feet[1] - ac->pos[1]) < 1.8f) {
         if (d < 1e-4f) { ex = 1.0f; ez = 0.0f; d = 1.0f; }
         push[0] += ex / d * (reach - d);
         push[2] += ez / d * (reach - d);
      }
   }
   return damage;
}

void actors_calm(Actors *a)
{
   for (uint32_t i = 0; i < a->actorCount; i++) {
      Actor *ac = &a->actors[i];
      if (ac->state == ST_DEAD) continue;
      ac->hostile = 0;
      ac->weaponOut = 0;
      ac->burn = 0;
      ac->talking = 0;
      if (ac->state != ST_IDLE && ac->state != ST_VARIATION) {
         set_state(ac, ST_WALK);
         memcpy(ac->target, ac->home, sizeof(ac->target));
         ac->stuckTime = 0.0f;
         start_anim(ac, ac->anims[AN_WALK]);
      }
   }
}

// ---------------------------------------------------------------------------------------
// The player's attacks and aim.

// Distance along `dir` from `eye` to actor `ac`'s body (a vertical capsule), or -1 if missed by
// more than `slack`.
static float hit_distance(const Actor *ac, const float eye[3], const float dir[3], float slack)
{
   float height = ac->radius > 3.0f ? ac->radius * 0.5f : 128.0f * ac->scale;
   float lying = ac->state == ST_DEAD || ac->state == ST_BLEEDOUT;
   float top = ac->pos[1] + (lying ? 0.6f : height), bottom = ac->pos[1];
   float cx = ac->pos[0] - eye[0], cz = ac->pos[2] - eye[2];
   float hd = sqrtf(dir[0] * dir[0] + dir[2] * dir[2]);
   if (hd < 1e-4f) return -1.0f;
   float along = (cx * dir[0] + cz * dir[2]) / hd; // horizontal distance along the aim
   if (along < 0.0f) return -1.0f;
   float side = fabsf(cx * dir[2] - cz * dir[0]) / hd;
   if (side > NPC_RADIUS + slack) return -1.0f;
   float y = eye[1] + dir[1] / hd * along;
   if (y < bottom - slack || y > top + slack) return -1.0f;
   return along / hd;
}

int actors_pick(const Actors *a, const float eye[3], const float dir[3], float maxDistance)
{
   int best = -1;
   float bestD = maxDistance;
   for (uint32_t i = 0; a->loaded && i < a->actorCount; i++) {
      if (a->actors[i].hidden) continue;
      float d = hit_distance(&a->actors[i], eye, dir, 0.15f);
      if (d >= 0.0f && d < bestD) {
         bestD = d;
         best = (int)i;
      }
   }
   return best;
}

// The player starts a swing: fighters facing them close by may raise their guard in time.
void actors_player_swings(Actors *a, const float eye[3], int power)
{
   for (uint32_t i = 0; a->loaded && i < a->actorCount; i++) {
      Actor *ac = &a->actors[i];
      if (ac->state != ST_COMBAT || !ac->hostile || ac->hidden || ac->radius > 4.0f || ac->foe >= 0) continue;
      if (ac->anims[AN_BLOCK] == ac->anims[AN_IDLE] || ac->anim == ac->anims[AN_ATTACK] || ac->anim == ac->anims[AN_POWER]) continue;
      float dx = eye[0] - ac->pos[0], dz = eye[2] - ac->pos[2], d = hypotf(dx, dz);
      if (d > REACH + 1.2f || d < 1e-3f) continue;
      float fx = sinf(ac->heading), fz = -cosf(ac->heading);
      if ((fx * dx + fz * dz) / d < 0.5f) continue;
      if (rnd(&ac->seed) < (power ? 0.2f : 0.35f)) ac->blockTime = 0.45f + rnd(&ac->seed) * 0.35f;
   }
}

static int gMeleeResult;
int actors_melee_result(void) { return gMeleeResult; }

int actors_melee(Actors *a, const float eye[3], const float dir[3], float reach, float damage, int kind)
{
   gMeleeResult = 0;
   int best = -1;
   float bestD = reach;
   for (uint32_t i = 0; a->loaded && i < a->actorCount; i++) {
      Actor *ac = &a->actors[i];
      if (ac->state == ST_DEAD || ac->hidden) continue;
      // A forgiving swing: anyone close in front, at body height.
      float cx = ac->pos[0] - eye[0], cz = ac->pos[2] - eye[2];
      float d = sqrtf(cx * cx + cz * cz) - NPC_RADIUS;
      float hd = sqrtf(dir[0] * dir[0] + dir[2] * dir[2]);
      if (d > bestD || hd < 1e-4f) continue;
      float facing = d > 0.05f ? (cx * dir[0] + cz * dir[2]) / (hd * (d + NPC_RADIUS)) : 1.0f;
      if (facing < 0.6f || fabsf(eye[1] - (ac->pos[1] + 1.2f)) > 2.2f) continue;
      bestD = d;
      best = (int)i;
   }
   if (best >= 0) {
      Actor *ac = &a->actors[best];
      // A raised guard facing the blow takes most of it (a power attack breaks the guard).
      float fx = sinf(ac->heading), fz = -cosf(ac->heading);
      float tx = eye[0] - ac->pos[0], tz = eye[2] - ac->pos[2], tl = hypotf(tx, tz);
      int facing = tl < 1e-3f || (fx * tx + fz * tz) / tl > 0.3f;
      int blocked = ac->blockTime > 0.0f && facing && ac->state == ST_COMBAT;
      if (blocked && (kind & DMG_POWER)) {
         ac->blockTime = 0.0f; // guard broken: staggered below
         blocked = 0;
      }
      if (blocked) {
         damage *= 0.2f;
         ac->blockTime = fmaxf(ac->blockTime, 0.25f);
         kind |= DMG_BLOCKED;
      }
      gMeleeResult = blocked ? 2 : 1;
      // The blow pushes them back a little (much more for a power attack).
      if (tl > 1e-3f && ac->radius < 4.0f) {
         float k = blocked ? 0.9f : (kind & DMG_POWER) ? 3.2f : 1.3f;
         ac->knock[0] = -tx / tl * k;
         ac->knock[1] = -tz / tl * k;
      }
      hurt(a, best, damage, kind);
   }
   return best;
}

int actors_cone(Actors *a, const float eye[3], const float dir[3], float range, float cosAngle, float damage, int kind)
{
   int hit = 0;
   for (uint32_t i = 0; a->loaded && i < a->actorCount; i++) {
      Actor *ac = &a->actors[i];
      if (ac->state == ST_DEAD || ac->hidden) continue;
      float c[3] = {ac->pos[0] - eye[0], ac->pos[1] + 1.0f - eye[1], ac->pos[2] - eye[2]};
      float d = sqrtf(c[0] * c[0] + c[1] * c[1] + c[2] * c[2]);
      if (d > range || d < 1e-3f) continue;
      float cosA = (c[0] * dir[0] + c[1] * dir[1] + c[2] * dir[2]) / d;
      if (cosA < cosAngle && d > 0.8f) continue;
      hurt(a, (int)i, damage, kind);
      hit++;
   }
   return hit;
}

int actors_shove(Actors *a, const float eye[3], const float dir[3], float range, float cosAngle, float force, float damage)
{
   int hit = 0;
   for (uint32_t i = 0; a->loaded && i < a->actorCount; i++) {
      Actor *ac = &a->actors[i];
      if (ac->state == ST_DEAD || ac->hidden || (ac->flags & ACTF_CHILD)) continue;
      float c[3] = {ac->pos[0] - eye[0], ac->pos[1] + 1.0f - eye[1], ac->pos[2] - eye[2]};
      float d = sqrtf(c[0] * c[0] + c[1] * c[1] + c[2] * c[2]);
      if (d > range || d < 1e-3f) continue;
      float cosA = (c[0] * dir[0] + c[1] * dir[1] + c[2] * dir[2]) / d;
      if (cosA < cosAngle && d > 1.0f) continue;
      if (ac->team == TEAM_PLAYER) continue; // friends are not thrown about
      float k = force * (1.0f - 0.5f * d / range);
      float hl = sqrtf(c[0] * c[0] + c[2] * c[2]);
      if (ac->radius <= 3.0f && hl > 1e-3f) { // a dragon stands its ground
         ac->knock[0] = c[0] / hl * k;
         ac->knock[1] = c[2] / hl * k;
      }
      hurt(a, (int)i, damage, DMG_POWER);
      hit++;
   }
   return hit;
}

int actors_compose(Actors *a, int dst, uint32_t covered)
{
   if (!a->loaded || dst < 0 || (uint32_t)dst >= a->actorCount) return 0;
   int head = actors_find(a, (covered & 0x2u) ? 0xFC000002u : 0xFC000001u);
   if (head < 0) head = actors_find(a, 0xFC000001u);
   if (head < 0) return 0; // no pieces: a body from before round 22
   if (!a->composeRoom) {
      // Room once for every piece's parts, after the file's own list.
      uint32_t room = 0;
      for (uint32_t i = 0; i < a->actorCount; i++)
         if ((a->actors[i].reference & 0xFF000000u) == 0xFE000000u || (a->actors[i].reference & 0xFFFFFFF0u) == 0xFC000000u)
            room += a->actors[i].partCount;
      uint32_t *grown = realloc(a->partRefs, (a->partRefCount + room + 1) * sizeof(uint32_t));
      if (!grown) return 0;
      a->partRefs = grown;
      a->composeBase = a->partRefCount;
      a->composeRoom = room;
   }
   uint32_t n = 0;
   for (uint32_t i = 0; i < a->actorCount; i++) {
      const Actor *pc = &a->actors[i];
      int skin = (pc->reference & 0xFF000000u) == 0xFE000000u;
      if (!skin && (int)i != head) continue;
      if (skin && ((pc->reference & 0x00FFFFFFu) & ~covered) == 0) continue; // all under armour
      for (uint32_t k = 0; k < pc->partCount && n < a->composeRoom; k++) a->partRefs[a->composeBase + n++] = a->partRefs[pc->firstPart + k];
   }
   a->actors[dst].firstPart = a->composeBase;
   a->actors[dst].partCount = n;
   return 1;
}

int actors_borrow_pose(Actors *dst, int di, const Actors *src, int si)
{
   if (!dst->loaded || !src->loaded || di < 0 || si < 0 || (uint32_t)di >= dst->actorCount || (uint32_t)si >= src->actorCount) return 0;
   Actor *d = &dst->actors[di];
   const Actor *s = &src->actors[si];
   uint32_t bones = src->skeletons[s->skeleton].boneCount;
   if (!s->cache || dst->skeletons[d->skeleton].boneCount != bones) return 0;
   if (!d->cache) d->cache = malloc(bones * 12 * sizeof(float));
   if (!d->cache) return 0;
   memcpy(d->cache, s->cache, bones * 12 * sizeof(float));
   memcpy(d->pos, s->pos, sizeof(d->pos));
   d->heading = s->heading;
   d->scale = s->scale;
   d->radius = s->radius;
   d->skin = s->skin;
   d->hair = s->hair;
   d->hitFlash = s->hitFlash;
   d->burn = s->burn;
   d->hidden = s->hidden;
   d->borrowed = d->posed = 1;
   return 1;
}

int actors_last_struck(const Actors *a, float forget)
{
   int i = a->struck - 1;
   if (!a->loaded || i < 0 || (uint32_t)i >= a->actorCount || a->struckAge > forget) return -1;
   const Actor *ac = &a->actors[i];
   if (ac->hidden || ac->state == ST_DEAD) return -1;
   return i;
}

// ---------------------------------------------------------------------------------------
// Posing

static void quat_rows(const float q[4], float s, const float t[3], float m[12])
{
   float x = q[0], y = q[1], z = q[2], w = q[3];
   m[0] = (1 - 2 * (y * y + z * z)) * s; m[1] = 2 * (x * y - z * w) * s;       m[2] = 2 * (x * z + y * w) * s;       m[3] = t[0];
   m[4] = 2 * (x * y + z * w) * s;       m[5] = (1 - 2 * (x * x + z * z)) * s; m[6] = 2 * (y * z - x * w) * s;       m[7] = t[1];
   m[8] = 2 * (x * z - y * w) * s;       m[9] = 2 * (y * z + x * w) * s;       m[10] = (1 - 2 * (x * x + y * y)) * s; m[11] = t[2];
}

// out = a * b for 3x4 affine row matrices.
static void mul34(const float a[12], const float b[12], float out[12])
{
   for (int r = 0; r < 3; r++) {
      for (int c = 0; c < 4; c++) {
         float v = a[r * 4 + 0] * b[0 * 4 + c] + a[r * 4 + 1] * b[1 * 4 + c] + a[r * 4 + 2] * b[2 * 4 + c];
         if (c == 3) v += a[r * 4 + 3];
         out[r * 4 + c] = v;
      }
   }
}

// A bone's local transform from an animation at `time` (looping clips wrap, others hold their
// last frame).
static void sample(const ActAnim *an, uint32_t bone, float time, float q[4], float t[3])
{
   float f = time * an->fps;
   uint32_t last = an->frames ? an->frames - 1 : 0;
   int loop = an->kind == 0;
   if (loop && last > 0) f = fmodf(f, (float)last);
   if (f > last) f = (float)last;
   if (f < 0) f = 0;
   uint32_t i0 = (uint32_t)f, i1 = i0 + 1 > last ? (loop ? 0 : last) : i0 + 1;
   float u = f - i0;
   const int16_t *r0 = an->rot + (i0 * an->bones + bone) * 4, *r1 = an->rot + (i1 * an->bones + bone) * 4;
   float d = 0;
   for (int k = 0; k < 4; k++) d += r0[k] * (float)r1[k];
   float sgn = d < 0 ? -1.0f : 1.0f;
   float l = 0;
   for (int k = 0; k < 4; k++) {
      q[k] = (r0[k] * (1 - u) + sgn * r1[k] * u) / 32767.0f;
      l += q[k] * q[k];
   }
   l = l > 1e-12f ? 1.0f / sqrtf(l) : 0.0f;
   for (int k = 0; k < 4; k++) q[k] *= l;
   const float *t0 = an->trans + (i0 * an->bones + bone) * 3, *t1 = an->trans + (i1 * an->bones + bone) * 3;
   for (int k = 0; k < 3; k++) t[k] = t0[k] * (1 - u) + t1[k] * u;
}

static void blend_into(float q[4], float t[3], const float q2[4], const float t2[3], float u)
{
   float d = q[0] * q2[0] + q[1] * q2[1] + q[2] * q2[2] + q[3] * q2[3];
   float s = d < 0 ? -1.0f : 1.0f, l = 0;
   for (int k = 0; k < 4; k++) {
      q[k] = q[k] * (1 - u) + s * q2[k] * u;
      l += q[k] * q[k];
   }
   l = 1.0f / sqrtf(l > 1e-12f ? l : 1.0f);
   for (int k = 0; k < 4; k++) q[k] *= l;
   for (int k = 0; k < 3; k++) t[k] = t[k] * (1 - u) + t2[k] * u;
}

static void pose_into(const Actors *a, uint32_t skeleton, const ActLayer *layers, int count, float *world)
{
   const ActSkeleton *sk = &a->skeletons[skeleton];
   for (uint32_t b = 0; b < sk->boneCount; b++) {
      const ActBone *bone = &sk->bones[b];
      float q[4], t[3];
      memcpy(q, bone->r, sizeof(q));
      memcpy(t, bone->t, sizeof(t));
      int first = 1;
      for (int l = 0; l < count; l++) {
         const ActLayer *ly = &layers[l];
         const ActAnim *an = &a->anims[ly->anim];
         if (ly->weight <= 0.0f || b >= an->bones || !an->frames || an->skeleton != skeleton) continue;
         if (ly->mask && !(bone->flags & ly->mask)) continue;
         if (an->partial && (b >= 128 || !(an->mask[b >> 5] & (1u << (b & 31))))) continue; // an overlay: only its bones
         float q2[4], t2[3];
         sample(an, b, ly->time, q2, t2);
         if (first && ly->weight >= 1.0f) {
            memcpy(q, q2, sizeof(q));
            memcpy(t, t2, sizeof(t));
         } else {
            blend_into(q, t, q2, t2, ly->weight);
         }
         first = 0;
      }
      float local[12];
      quat_rows(q, bone->s, t, local);
      if (bone->parent < 0) memcpy(world + b * 12, local, sizeof(local));
      else mul34(world + bone->parent * 12, local, world + b * 12);
   }
}

void actors_pose(Actors *a, uint32_t skeleton, const ActLayer *layers, int count)
{
   pose_into(a, skeleton, layers, count, a->world);
}

const float *actors_bone(const Actors *a, uint32_t bone)
{
   return a->world + bone * 12;
}

static void ragdoll_pose(const Actors *a, const Actor *ac, float *world);

static void pose_actor(const Actors *a, const Actor *ac, float *world)
{
   if (ac->rag) {
      ragdoll_pose(a, ac, world);
      return;
   }
   ActLayer layers[2] = {{ac->prevAnim, ac->prevTime, 1.0f, 0}, {ac->anim, ac->animTime, ac->blend, 0}};
   if (ac->blend >= 1.0f) pose_into(a, ac->skeleton, layers + 1, 1, world);
   else pose_into(a, ac->skeleton, layers, 2, world);
}

void actors_head(const Actors *a, int actor, float out[3])
{
   const Actor *ac = &a->actors[actor];
   float h = (ac->state == ST_DEAD || ac->state == ST_BLEEDOUT) ? 0.5f : 118.0f * ac->scale;
   out[0] = ac->pos[0];
   out[1] = ac->pos[1] + h;
   out[2] = ac->pos[2];
}

// ---------------------------------------------------------------------------------------
// Drawing

static void claim_ring(Actors *a)
{
   uint32_t n = vgfx_frame_number();
   if (n != a->ringFrame) { // a new frame: this frame's half of the ring
      a->ringFrame = n;
      a->ringNext = vgfx_frame_parity() * a->ringSlots;
      a->ringEnd = a->ringNext + a->ringSlots;
   }
}

static void bind(Actors *a, const void *frame, uint32_t frameSize)
{
   claim_ring(a);
   GX2SetShaderMode(GX2_SHADER_MODE_UNIFORM_BLOCK);
   GX2SetFetchShader(&a->group.fetchShader);
   GX2SetVertexShader(a->group.vertexShader);
   GX2SetPixelShader(a->group.pixelShader);
   GX2SetVertexUniformBlock(a->vsFrame, frameSize, frame);
   GX2SetPixelUniformBlock(a->psFrame, frameSize, frame);
   GX2SetPixelSampler(&a->sampler, a->samplerUnit);
   GX2SetDepthOnlyControl(TRUE, TRUE, GX2_COMPARE_FUNC_LEQUAL);
   GX2SetCullOnlyControl(GX2_FRONT_FACE_CCW, FALSE, FALSE);
   GX2RSetAttributeBuffer(&a->vertices, 0, VERTEX_SIZE, 0);
   a->boundFrame = frame;
}

static int part_shown(const Actor *ac, const ActPart *pt)
{
   if ((pt->flags & PARTF_WEAPON_DRAWN) && (!ac->weaponOut || ((pt->flags >> 8) & 0xFF) != ac->variant)) return 0;
   if ((pt->flags & PARTF_WEAPON_SHEATHED) && ac->weaponOut) return 0;
   return 1;
}

// Fills one part's skinning uniforms (CPU only: safe on any core).
static void fill_part(const Actors *a, const Actor *ac, const ActPart *pt, const float *world, const float rows[12], const float tint[4], SkinUniforms *u)
{
   memcpy(u->rows, rows, sizeof(u->rows));
   memcpy(u->tint, tint, sizeof(u->tint));
   u->params[0] = pt->alphaCutoff;
   u->params[1] = u->params[2] = u->params[3] = 0.0f;
   // Skin overlaid with the person's skin tone, hair multiplied by their hair colour (the
   // colour travels as one exact float: r * 65536 + g * 256 + b).
   uint32_t colour = (pt->flags & PARTF_TINT_SKIN) ? ac->skin : (pt->flags & PARTF_TINT_HAIR) ? ac->hair : 0;
   if (colour) {
      u->params[1] = (pt->flags & PARTF_TINT_SKIN) ? 2.0f : 1.0f;
      u->params[2] = (float)(colour & 0xFFFFFFu);
   }
   for (uint32_t b = 0; b < pt->boneCount; b++) mul34(world + pt->bones[b] * 12, pt->binds + b * 12, u->bones + b * 12);
   uint32_t words = (uint32_t)((uint8_t *)(u->bones + pt->boneCount * 12) - (uint8_t *)u) / 4;
   uint32_t *w = (uint32_t *)u; // uniform blocks are read little-endian by the GPU
   for (uint32_t n = 0; n < words; n++) w[n] = __builtin_bswap32(w[n]);
   // Write the data out of this core's cache; the GPU side is invalidated on the graphics core.
   DCFlushRange(u, (uint32_t)((uint8_t *)(u->bones + pt->boneCount * 12) - (uint8_t *)u));
}

static void submit_part(Actors *a, const ActPart *pt, const SkinUniforms *u)
{
   GX2SetVertexUniformBlock(a->vsSkin, sizeof(*u), u);
   GX2SetPixelUniformBlock(a->psSkin, sizeof(*u), u);
   GX2SetPixelTexture(pt->texture < a->textureCount ? &a->textures[pt->texture] : &a->blank, a->samplerUnit);
   GX2RSetAttributeBuffer(&a->vertices, 0, VERTEX_SIZE, pt->vertexOffset);
   GX2DrawIndexedEx(GX2_PRIMITIVE_MODE_TRIANGLES, pt->indexCount, GX2_INDEX_TYPE_U16, a->indices + pt->indexOffset, 0, 1);
}

void actors_draw_posed(Actors *a, const Actor *ac, const float rows[12], const float tint[4], const void *frame,
                       uint32_t frameSize)
{
   if (a->boundFrame != frame || a->ringFrame != vgfx_frame_number()) bind(a, frame, frameSize);
   for (uint32_t k = 0; k < ac->partCount; k++) {
      const ActPart *pt = &a->parts[a->partRefs[ac->firstPart + k]];
      if (!part_shown(ac, pt)) continue;
      if (a->ringNext >= a->ringEnd) return;
      SkinUniforms *u = (SkinUniforms *)(a->ring + a->ringNext++ * SLOT_BYTES);
      fill_part(a, ac, pt, a->world, rows, tint, u);
      GX2Invalidate(GX2_INVALIDATE_MODE_UNIFORM_BLOCK, u, sizeof(*u));
      submit_part(a, pt, u);
   }
}

// One visible actor this frame: where its uniforms go.
typedef struct {
   uint32_t actor, firstSlot, slots, repose;
} DrawItem;

typedef struct {
   Actors *a;
   DrawItem *items;
} PrepareJob;

// Posing and skinning matrices for one visible actor, on whichever core picks it up.
static void prepare_one(void *arg, uint32_t index, uint32_t thread)
{
   PrepareJob *job = arg;
   Actors *a = job->a;
   const DrawItem *it = &job->items[index];
   Actor *ac = &a->actors[it->actor];
   uint32_t bones = a->skeletons[ac->skeleton].boneCount;
   float *world = a->world + (size_t)thread * a->worldStride;
   if (!it->repose && ac->cache) {
      memcpy(world, ac->cache, bones * 12 * sizeof(float));
   } else {
      pose_actor(a, ac, world);
      if (ac->cache) memcpy(ac->cache, world, bones * 12 * sizeof(float));
   }
   // Character space (Creation units: x east, y north, z up, facing +y) to the world.
   float s = ac->scale, ch = cosf(ac->heading), sh = sinf(ac->heading);
   float rows[12] = {s * ch, s * sh, 0, ac->pos[0], 0, 0, s, ac->pos[1], s * sh, -s * ch, 0, ac->pos[2]};
   if (ac->pitch != 0.0f || ac->roll != 0.0f) {
      // A flying dragon: nose up or down (pitch, about the character's x) and banked (roll,
      // about its y), then turned to its heading.
      float cp = cosf(ac->pitch), sp = sinf(ac->pitch), cr = cosf(ac->roll), sr = sinf(ac->roll);
      // Character-space rotation R = Rx(pitch) * Ry(roll).
      const float r[9] = {cr, 0, sr, sp * sr, cp, -sp * cr, -cp * sr, sp, cp * cr};
      float base[9] = {s * ch, s * sh, 0, 0, 0, s, s * sh, -s * ch, 0};
      for (int row = 0; row < 3; row++)
         for (int col = 0; col < 3; col++)
            rows[row * 4 + col] = base[row * 3 + 0] * r[0 * 3 + col] + base[row * 3 + 1] * r[1 * 3 + col] + base[row * 3 + 2] * r[2 * 3 + col];
   }
   float tint[4] = {1.0f, 1.0f, 1.0f, 1.0f};
   if (ac->hitFlash > 0.0f) { // a red flash when hit
      float f = ac->hitFlash / 0.25f;
      tint[0] = 1.0f + 0.9f * f;
      tint[1] = tint[2] = 1.0f - 0.45f * f;
   }
   if (ac->burn > 0.0f) {
      tint[0] *= 1.3f;
      tint[1] *= 0.95f;
      tint[2] *= 0.7f;
   }
   uint32_t slot = it->firstSlot;
   for (uint32_t k = 0; k < ac->partCount && slot < it->firstSlot + it->slots; k++) {
      const ActPart *pt = &a->parts[a->partRefs[ac->firstPart + k]];
      if (!part_shown(ac, pt)) continue;
      fill_part(a, ac, pt, world, rows, tint, (SkinUniforms *)(a->ring + slot++ * SLOT_BYTES));
   }
}

void actors_draw(Actors *a, const void *frame, uint32_t frameSize, Mat4 viewProj, const float cam[3], float maxDistance)
{
   a->lastDrawn = 0;
   a->lastAnimated = 0;
   if (!a->loaded || !a->actorCount) return;
   float planes[6][4];
   frustum_planes(&viewProj, planes);
   uint32_t frameNo = vgfx_frame_number();
   claim_ring(a);
   // Who is on screen, and which uniform slots each one gets (on this core).
   uint32_t n = 0;
   for (uint32_t i = 0; i < a->actorCount; i++) {
      Actor *ac = &a->actors[i];
      float dx = ac->pos[0] - cam[0], dy = ac->pos[1] - cam[1], dz = ac->pos[2] - cam[2];
      float dist = sqrtf(dx * dx + dy * dy + dz * dz);
      ac->visible = 0;
      if (ac->hidden || dist > maxDistance + ac->radius) continue;
      float height = ac->radius; // render units from the feet
      float centre[3] = {ac->pos[0], ac->pos[1] + height * 0.5f, ac->pos[2]};
      // Someone held in a scripted pose (the prisoners on the cart) can sit well away from
      // their root: the cart's idles carry each passenger to their own seat. Their sphere has
      // to reach that far, or they vanish when looked straight at.
      float reach = height * 0.85f + (ac->scripted && ac->scriptMode == SCR_HELD ? 4.5f : 0.0f);
      if (!sphere_in_frustum(planes, centre, reach)) continue;
      uint32_t slots = 0;
      for (uint32_t k = 0; k < ac->partCount; k++)
         slots += part_shown(ac, &a->parts[a->partRefs[ac->firstPart + k]]);
      if (a->ringNext + slots > a->ringEnd) break;
      // Distant people move too little on screen to need a new pose every frame.
      int every = ac->hostile || dist < FULL_RATE_DISTANCE ? 1 : dist < 45.0f ? 2 : 3;
      if (!ac->cache) ac->cache = malloc(a->skeletons[ac->skeleton].boneCount * 12 * sizeof(float));
      int repose = !ac->borrowed && (every == 1 || (frameNo + i) % (uint32_t)every == 0 || !ac->posed);
      ac->posed = 1;
      ((DrawItem *)a->drawItems)[n++] = (DrawItem){i, a->ringNext, slots, (uint32_t)repose};
      a->ringNext += slots;
      a->lastAnimated += (uint32_t)repose;
      ac->visible = 1;
   }
   // Posing and skinning on all three cores.
   PrepareJob job = {a, (DrawItem *)a->drawItems};
   jobs_for(prepare_one, &job, n);
   // Then the draws, in order, on this core.
   if (n) {
      uint32_t first = a->drawItems ? ((DrawItem *)a->drawItems)[0].firstSlot : 0;
      GX2Invalidate(GX2_INVALIDATE_MODE_UNIFORM_BLOCK, a->ring + first * SLOT_BYTES, (a->ringNext - first) * SLOT_BYTES);
   }
   bind(a, frame, frameSize);
   for (uint32_t k = 0; k < n; k++) {
      const DrawItem *it = &((DrawItem *)a->drawItems)[k];
      const Actor *ac = &a->actors[it->actor];
      uint32_t slot = it->firstSlot;
      for (uint32_t p = 0; p < ac->partCount && slot < it->firstSlot + it->slots; p++) {
         const ActPart *pt = &a->parts[a->partRefs[ac->firstPart + p]];
         if (!part_shown(ac, pt)) continue;
         submit_part(a, pt, (const SkinUniforms *)(a->ring + slot++ * SLOT_BYTES));
      }
      a->lastDrawn++;
   }
}

void actors_free(Actors *a)
{
   if (a->skeletons)
      for (uint32_t i = 0; i < a->skeletonCount; i++) free(a->skeletons[i].bones);
   if (a->anims)
      for (uint32_t i = 0; i < a->animCount; i++) {
         free(a->anims[i].rot);
         free(a->anims[i].trans);
      }
   if (a->textures) {
      for (uint32_t i = 0; i < a->textureCount; i++) free_texture(&a->textures[i]);
      free(a->textures);
   }
   free_texture(&a->blank);
   if (a->parts)
      for (uint32_t i = 0; i < a->partCount; i++) {
         free(a->parts[i].bones);
         free(a->parts[i].binds);
      }
   if (a->actors)
      for (uint32_t i = 0; i < a->actorCount; i++) {
         free(a->actors[i].cache);
         if (a->actors[i].rag) free(a->actors[i].rag->bind);
         free(a->actors[i].rag);
      }
   if (a->days)
      for (uint32_t i = 0; i < a->dayCount; i++) free(a->days[i].spots);
   free(a->days);
   free(a->skeletons);
   free(a->anims);
   free(a->parts);
   free(a->actors);
   free(a->partRefs);
   free(a->named);
   free(a->routePoints);
   free(a->world);
   free(a->drawItems);
   if (a->vertices.buffer) GX2RDestroyBufferEx(&a->vertices, 0);
   if (a->indices) MEMFreeToDefaultHeap(a->indices);
   if (a->ring) MEMFreeToDefaultHeap(a->ring);
   // (the shared shader group stays for the next area)
   memset(a, 0, sizeof(*a));
}

// ---------------------------------------------------------------------------------------
// Quests: people (and dragons) the script moves.

uint32_t actors_hash(const char *name)
{
   uint32_t h = 0x811c9dc5u;
   for (const char *c = name; *c; c++) {
      uint8_t b = (uint8_t)*c;
      if (b >= 'A' && b <= 'Z') b = (uint8_t)(b - 'A' + 'a');
      h ^= b;
      h *= 0x01000193u;
   }
   return h;
}

int actors_named(const Actors *a, int i, const char *name)
{
   if (i < 0 || (uint32_t)i >= a->actorCount || !name) return -1;
   uint32_t h = actors_hash(name), sk = a->actors[i].skeleton;
   for (uint32_t k = 0; k < a->namedCount; k++)
      if (a->named[k].skeleton == sk && a->named[k].hash == h) return (int)a->named[k].anim;
   return -1;
}

int actors_find(const Actors *a, uint32_t reference)
{
   for (uint32_t i = 0; a->loaded && i < a->actorCount; i++)
      if (a->actors[i].reference == reference) return (int)i;
   return -1;
}

static Actor *get(Actors *a, int i) { return (i >= 0 && (uint32_t)i < a->actorCount) ? &a->actors[i] : NULL; }

void actors_drive(Actors *a, int i, const float pos[3], float heading, int slot, int restart, float dt)
{
   Actor *ac = get(a, i);
   if (!ac || slot < 0 || slot >= ACT_ANIMS) return;
   memcpy(ac->pos, pos, sizeof(ac->pos));
   ac->heading = heading;
   if (restart) restart_anim(ac, ac->anims[slot]);
   else start_anim(ac, ac->anims[slot]);
   ac->animTime += dt;
   ac->prevTime += dt;
   if (ac->blend < 1.0f) ac->blend = fminf(1.0f, ac->blend + dt / BLEND_TIME);
}

void actors_show(Actors *a, int i, int shown)
{
   Actor *ac = get(a, i);
   if (!ac) return;
   ac->hidden = !shown;
   if (shown) ac->posed = 0;
}

void actors_put(Actors *a, int i, const float pos[3], float heading, const Terrain *t, Objects *o)
{
   Actor *ac = get(a, i);
   if (!ac) return;
   memcpy(ac->pos, pos, 12);
   memcpy(ac->home, pos, 12);
   ac->heading = heading;
   ac->goal[3] = NAN;
   ac->pitch = ac->roll = 0.0f;
   if (ac->scriptMode != SCR_FLY && ac->scriptMode != SCR_PERCH) {
      float g = ground_under(t, o, pos[0], pos[2], pos[1] + 0.8f);
      if (!isnan(g)) ac->pos[1] = ac->home[1] = g;
   }
   ac->scripted = 1;
   ac->scriptMode = SCR_STAND;
   ac->pathCount = ac->pathAt = 0;
   ac->posed = 0;
}

void actors_set_clip(Actors *a, int i, int slot)
{
   Actor *ac = get(a, i);
   if (ac && slot >= 0 && slot < ACT_ANIMS && ac->overrideAnim < 0) start_anim(ac, ac->anims[slot]);
}

void actors_set_pose(Actors *a, int i, const float pos[3], float heading)
{
   Actor *ac = get(a, i);
   if (!ac) return;
   memcpy(ac->pos, pos, 12);
   ac->heading = heading;
}

static void plan_path(Actors *a, Actor *ac, const float to[3])
{
   ac->pathCount = 0;
   ac->pathAt = 0;
   if (a->nav) ac->pathCount = navmesh_path(a->nav, ac->pos, to, &ac->path[0][0], ACT_PATH);
   if (ac->pathCount <= 0) {
      memcpy(ac->path[0], to, 12);
      ac->pathCount = 1;
   }
   ac->stuckTime = 0.0f;
}

void actors_walk(Actors *a, int i, const float to[4], int run, int lead)
{
   Actor *ac = get(a, i);
   if (!ac) return;
   ac->scripted = 1;
   ac->scriptMode = lead ? SCR_LEAD : SCR_WALK;
   memcpy(ac->goal, to, 16);
   ac->run = run;
   ac->arrived = 0;
   ac->overrideAnim = -1;
   if (ac->state != ST_DEAD && ac->state != ST_COMBAT) set_state(ac, ST_WALK);
   plan_path(a, ac, to);
}

void actors_follow(Actors *a, int i)
{
   Actor *ac = get(a, i);
   if (!ac) return;
   ac->scripted = 1;
   ac->scriptMode = SCR_FOLLOW;
   ac->repath = 0.0f;
   ac->overrideAnim = -1;
}

void actors_stand(Actors *a, int i)
{
   Actor *ac = get(a, i);
   if (!ac) return;
   ac->scripted = 1;
   ac->scriptMode = SCR_STAND;
   ac->pathCount = 0;
}

void actors_release(Actors *a, int i)
{
   Actor *ac = get(a, i);
   if (!ac) return;
   ac->scripted = 0;
   ac->scriptMode = SCR_STAND;
   ac->overrideAnim = -1;
   memcpy(ac->home, ac->pos, 12);
}

// ---------------------------------------------------------------------------------------
// Townsfolk's days.

// Where someone's spot is, a little way from its middle (so a crowd does not stand in one place).
static void spot_point(Actor *ac, const float spot[5], float out[3])
{
   float r = fminf(spot[3] * 0.5f, 3.0f);
   float ang = rnd(&ac->seed) * 6.2831853f, len = rnd(&ac->seed) * r;
   out[0] = spot[0] + cosf(ang) * len;
   out[1] = spot[1];
   out[2] = spot[2] + sinf(ang) * len;
}

// Can the player see this spot? (People only pop in and out where nobody is watching.)
static int in_sight(const float p[3], const float cam[3], const float look[3])
{
   float dx = p[0] - cam[0], dz = p[2] - cam[2], d = sqrtf(dx * dx + dz * dz);
   if (d > 45.0f) return 0;
   if (d < 6.0f) return 1;
   float lh = sqrtf(look[0] * look[0] + look[2] * look[2]) + 1e-4f;
   return (dx * look[0] + dz * look[2]) / (d * lh) > 0.45f;
}

// The nearest door to another area (where people come out of and go into), NULL if none near.
static const float *nearest_door(const Objects *o, const float p[3], float within)
{
   const float *best = NULL;
   float bd = within;
   for (uint32_t k = 0; o && k < o->doorCount; k++) {
      const float *dp = o->doors[k].position;
      float d = hypotf(dp[0] - p[0], dp[2] - p[2]);
      if (d < bd && fabsf(dp[1] - p[1]) < 8.0f) {
         bd = d;
         best = dp;
      }
   }
   return best;
}

void actors_schedule(Actors *a, const Terrain *t, Objects *o, float hour, const float cam[3], const float look[3], int initial)
{
   if (!a->loaded || !a->days) return;
   int h = ((int)floorf(hour) % 24 + 24) % 24;
   for (uint32_t i = 0; i < a->actorCount; i++) {
      Actor *ac = &a->actors[i];
      if (ac->day < 0 || ac->state == ST_DEAD) continue;
      // Quests, fights and conversations come first.
      if ((ac->scripted && ac->dayState == 0) || ac->hostile || ac->talking) continue;
      if (ac->hidden && !ac->dayHidden && ac->spot != -2) continue; // a quest has them out of sight
      const ActDay *d = &a->days[ac->day];
      int want = d->hours[h] == 255 ? -1 : d->hours[h];
      if (want >= 0 && (int)d->spots[want][4] == DAY_SLEEP) want = -1; // asleep in bed: out of sight
      // Walking somewhere for their day: settle on arriving.
      if (ac->dayState == 1 && (ac->arrived || ac->scriptMode != SCR_WALK)) {
         ac->dayState = 0;
         actors_release(a, (int)i);
         ac->wanderRadius = ac->spot >= 0 ? fminf(d->spots[ac->spot][3], 10.0f) : 0.0f;
      }
      if (ac->dayState == 2 && (ac->arrived || ac->scriptMode != SCR_WALK || !in_sight(ac->pos, cam, look))) {
         // Gone indoors (or out of sight on the way): elsewhere until their next spot here.
         ac->dayState = 0;
         actors_release(a, (int)i);
         ac->hidden = ac->dayHidden = 1;
      }
      int first = initial || ac->spot == -2; // just loaded: everyone straight to where they are
      if (want == ac->spot && !first) continue;
      int was = ac->spot;
      ac->spot = want;
      if (want < 0) {
         if (first || ac->hidden || !in_sight(ac->pos, cam, look)) {
            ac->hidden = ac->dayHidden = 1;
            ac->dayState = 0;
         } else {
            // Off to the nearest door (home, the inn), or just away.
            const float *door = nearest_door(o, ac->pos, 40.0f);
            float to[4] = {door ? door[0] : ac->pos[0], door ? door[1] : ac->pos[1], door ? door[2] : ac->pos[2], NAN};
            if (!door) {
               ac->hidden = ac->dayHidden = 1;
               continue;
            }
            actors_walk(a, (int)i, to, 0, 0);
            ac->dayState = 2;
         }
         continue;
      }
      const float *spot = d->spots[want];
      float p[3];
      spot_point(ac, spot, p);
      float to[4] = {p[0], p[1], p[2], NAN};
      if (first || (ac->hidden && !in_sight(p, cam, look))) {
         // Simply there.
         actors_put(a, (int)i, p, ac->heading, t, o);
         actors_release(a, (int)i);
         ac->hidden = ac->dayHidden = 0;
         ac->dayState = 0;
         ac->wanderRadius = fminf(spot[3], 10.0f);
         ac->posed = 0;
      } else if (ac->hidden) {
         // Coming out of a door near the spot, then over to it.
         const float *door = nearest_door(o, p, 40.0f);
         if (door && !in_sight(door, cam, look)) {
            float at[3] = {door[0], door[1], door[2]};
            actors_put(a, (int)i, at, ac->heading, t, o);
         } else {
            continue; // wait until it can happen unseen
         }
         ac->hidden = ac->dayHidden = 0;
         ac->posed = 0;
         actors_walk(a, (int)i, to, 0, 0);
         ac->dayState = 1;
      } else {
         // On to their next spot.
         actors_walk(a, (int)i, to, 0, 0);
         ac->dayState = 1;
      }
      (void)was;
   }
}

void actors_hold(Actors *a, int i)
{
   Actor *ac = get(a, i);
   if (!ac) return;
   ac->scripted = 1;
   ac->scriptMode = SCR_HELD;
}

void actors_play(Actors *a, int i, const char *name, int once)
{
   Actor *ac = get(a, i);
   if (!ac) return;
   if (!name || !strcmp(name, "-")) {
      ac->overrideAnim = -1;
      if (ac->state != ST_DEAD) start_anim(ac, ac->anims[AN_IDLE]);
      return;
   }
   int anim = actors_named(a, i, name);
   if (anim < 0) return;
   ac->overrideAnim = anim;
   ac->overrideOnce = once;
   restart_anim(ac, (uint32_t)anim);
   if (!ac->scripted) {
      ac->scripted = 1;
      ac->scriptMode = SCR_STAND;
   }
}

void actors_face(Actors *a, int i, const float at[3])
{
   Actor *ac = get(a, i);
   if (!ac) return;
   float dx = at[0] - ac->pos[0], dz = at[2] - ac->pos[2];
   if (dx * dx + dz * dz > 1e-6f) ac->goal[3] = atan2f(dx, -dz);
   ac->scripted = 1;
   if (ac->scriptMode == SCR_WALK || ac->scriptMode == SCR_LEAD) return;
   ac->scriptMode = SCR_STAND;
   ac->arrived = 0; // turn towards goal[3]
}

void actors_set_team(Actors *a, int i, int team)
{
   Actor *ac = get(a, i);
   if (ac) ac->team = team;
}

void actors_set_hostile(Actors *a, int i, int hostile)
{
   Actor *ac = get(a, i);
   if (!ac || ac->state == ST_DEAD) return;
   if (hostile) {
      ac->team = TEAM_ENEMY;
      ac->hostile = 1;
      ac->foe = -1;
      ac->foeCheck = 0.0f;
      ac->flags |= ACTF_FIGHTS;
      if (ac->damage <= 0.0f) ac->damage = 8.0f;
      ac->overrideAnim = -1;
      set_state(ac, ST_COMBAT);
   } else {
      ac->hostile = 0;
      ac->weaponOut = 0;
      if (ac->team == TEAM_ENEMY) ac->team = TEAM_NONE;
      set_state(ac, ST_IDLE);
      start_anim(ac, ac->anims[AN_IDLE]);
   }
}

void actors_kill(Actors *a, int i)
{
   Actor *ac = get(a, i);
   if (!ac || ac->state == ST_DEAD) return;
   ac->health = 0.0f;
   ac->hostile = 0;
   ac->overrideAnim = -1;
   ac->scriptMode = SCR_STAND;
   set_state(ac, ST_DEAD);
   restart_anim(ac, ac->anims[AN_DEATH]);
   start_ragdoll(a, ac, 10.0f);
}

int actors_dead(const Actors *a, int i)
{
   if (i < 0 || (uint32_t)i >= a->actorCount) return 1;
   const Actor *ac = &a->actors[i];
   return ac->state == ST_DEAD || (ac->hidden && ac->health <= 0.0f);
}

void actors_fly(Actors *a, int i, const float *points, int count, float speed)
{
   Actor *ac = get(a, i);
   if (!ac) return;
   // The curve starts where the dragon is now and passes through each point in turn.
   if (count > ACT_FLY - 1) count = ACT_FLY - 1;
   memcpy(ac->flyPoints[0], ac->pos, 12);
   memcpy(ac->flyPoints[1], points, (size_t)count * 12);
   ac->flyCount = count + 1;
   ac->flyAt = 0;
   ac->flyU = 0.0f;
   ac->flySpeed = speed;
   ac->scripted = 1;
   ac->scriptMode = SCR_FLY;
   ac->arrived = count == 0;
   ac->overrideAnim = -1;
   ac->hidden = 0;
}

void actors_perch(Actors *a, int i, const float at[4], const char *anim)
{
   Actor *ac = get(a, i);
   if (!ac) return;
   memcpy(ac->pos, at, 12);
   ac->heading = at[3];
   ac->pitch = ac->roll = 0.0f;
   ac->scripted = 1;
   ac->scriptMode = SCR_PERCH;
   ac->arrived = 1;
   if (anim) actors_play(a, i, anim, 1);
}

// A point on the Catmull-Rom curve through the flight's points: segment k at u (0..1), and its
// direction of travel.
static void fly_curve(const Actor *ac, int k, float u, float out[3], float tangent[3])
{
   int n = ac->flyCount;
   const float *p0 = ac->flyPoints[k > 0 ? k - 1 : 0], *p1 = ac->flyPoints[k], *p2 = ac->flyPoints[k + 1 < n ? k + 1 : n - 1],
               *p3 = ac->flyPoints[k + 2 < n ? k + 2 : n - 1];
   float u2 = u * u, u3 = u2 * u;
   for (int c = 0; c < 3; c++) {
      out[c] = 0.5f * (2.0f * p1[c] + (-p0[c] + p2[c]) * u + (2.0f * p0[c] - 5.0f * p1[c] + 4.0f * p2[c] - p3[c]) * u2 +
                       (-p0[c] + 3.0f * p1[c] - 3.0f * p2[c] + p3[c]) * u3);
      tangent[c] = 0.5f * ((-p0[c] + p2[c]) + 2.0f * (2.0f * p0[c] - 5.0f * p1[c] + 4.0f * p2[c] - p3[c]) * u +
                           3.0f * (-p0[c] + 3.0f * p1[c] - 3.0f * p2[c] + p3[c]) * u2);
   }
}

// A dragon's flight: along a smooth curve through its points at its speed, banking into the
// turns and slowing for the last stretch (it lands there, or hovers). It always gets there.
static void fly_update(Actors *a, Actor *ac, float dt)
{
   int i = (int)(ac - a->actors);
   if (ac->flyAt >= ac->flyCount - 1) {
      ac->arrived = 1;
      int hover = actors_named(a, i, "hover");
      start_anim(ac, hover >= 0 ? (uint32_t)hover : ac->anims[AN_COWER]);
      ac->roll *= 1.0f - fminf(1.0f, dt * 2.0f);
      ac->pitch *= 1.0f - fminf(1.0f, dt * 2.0f);
      return;
   }
   float step = ac->flySpeed * dt;
   if (ac->flyAt == ac->flyCount - 2) {
      // The last stretch: slow down as the end comes near.
      const float *end = ac->flyPoints[ac->flyCount - 1];
      float dx = end[0] - ac->pos[0], dy = end[1] - ac->pos[1], dz = end[2] - ac->pos[2];
      float left = sqrtf(dx * dx + dy * dy + dz * dz);
      step *= 0.35f + 0.65f * fminf(1.0f, left / 40.0f);
   }
   float p[3], t[3];
   for (int guard = 0; guard < 8 && step > 1e-5f; guard++) {
      fly_curve(ac, ac->flyAt, ac->flyU, p, t);
      float speed = sqrtf(t[0] * t[0] + t[1] * t[1] + t[2] * t[2]);
      if (speed < 1e-4f) speed = 1e-4f;
      float du = step / speed;
      if (ac->flyU + du < 1.0f) {
         ac->flyU += du;
         step = 0.0f;
      } else {
         step -= (1.0f - ac->flyU) * speed;
         ac->flyU = 0.0f;
         ac->flyAt++;
         if (ac->flyAt >= ac->flyCount - 1) break;
      }
   }
   int k = ac->flyAt < ac->flyCount - 1 ? ac->flyAt : ac->flyCount - 2;
   float u = ac->flyAt < ac->flyCount - 1 ? ac->flyU : 1.0f;
   fly_curve(ac, k, u, p, t);
   memcpy(ac->pos, p, 12);
   float h = sqrtf(t[0] * t[0] + t[2] * t[2]);
   float before = ac->heading;
   if (h > 1e-4f) ac->heading = atan2f(t[0], -t[2]);
   float turn = wrap_angle(ac->heading - before);
   float wantPitch = fmaxf(-0.6f, fminf(0.6f, atan2f(t[1], h)));
   float wantRoll = fmaxf(-0.7f, fminf(0.7f, -turn / fmaxf(dt, 1e-3f) * 0.6f));
   ac->pitch += (wantPitch - ac->pitch) * fminf(1.0f, dt * 2.5f);
   ac->roll += (wantRoll - ac->roll) * fminf(1.0f, dt * 2.0f);
   int anim = fabsf(ac->roll) > 0.25f ? actors_named(a, i, ac->roll > 0 ? "bank_left" : "bank_right")
              : t[1] > 0.05f * h ? actors_named(a, i, "fly") : actors_named(a, i, "glide");
   if (anim < 0) anim = actors_named(a, i, "fly");
   start_anim(ac, anim >= 0 ? (uint32_t)anim : ac->anims[AN_RUN]);
}

// Following a planned path; returns 1 on arriving.
static int walk_path(Actors *a, Actor *ac, const Terrain *t, Objects *o, float speed, float dt)
{
   while (ac->pathAt < ac->pathCount) {
      const float *p = ac->path[ac->pathAt];
      float dx = p[0] - ac->pos[0], dz = p[2] - ac->pos[2];
      if (dx * dx + dz * dz > 0.35f * 0.35f) break;
      ac->pathAt++;
   }
   if (ac->pathAt >= ac->pathCount) return 1;
   const float *p = ac->path[ac->pathAt];
   start_anim(ac, ac->anims[speed > WALK_SPEED * 1.2f ? AN_RUN : AN_WALK]);
   if (o && o->openDoorCount) {
      // A closed (unlocked) door in the way: they open it, as Skyrim's people do.
      int door = objects_door_near(o, ac->pos, 1.4f);
      if (door >= 0) objects_door_set(o, door, 1);
   }
   float before = ac->stuckTime;
   step_towards(ac, t, o, p[0], p[2], speed, dt, 0);
   if (ac->stuckTime <= before) ac->stuckTime = fmaxf(0.0f, ac->stuckTime - dt * 0.5f);
   if (ac->stuckTime > 2.5f) {
      // Wedged (a closed door, a cart): step onto the corner and carry on.
      ac->pos[0] = p[0];
      ac->pos[2] = p[2];
      float g = ground_under(t, o, p[0], p[2], p[1] + 1.0f);
      ac->pos[1] = isnan(g) ? p[1] : g;
      ac->stuckTime = 0.0f;
      ac->pathAt++;
   }
   (void)a;
   return 0;
}

static void scripted(Actors *a, int i, const Terrain *t, Objects *o, const ActPlayer *pl, float dt)
{
   Actor *ac = &a->actors[i];
   float px = pl->feet[0] - ac->pos[0], pz = pl->feet[2] - ac->pos[2];
   float playerDist = sqrtf(px * px + pz * pz);
   // A named clip playing once, then back to standing.
   if (ac->overrideAnim >= 0) {
      if (ac->anim != (uint32_t)ac->overrideAnim) start_anim(ac, (uint32_t)ac->overrideAnim);
      if (ac->overrideOnce && ac->animTime >= a->anims[ac->overrideAnim].duration) {
         ac->overrideAnim = -1;
         if (ac->scriptMode != SCR_PERCH) start_anim(ac, ac->anims[AN_IDLE]);
      }
      if (ac->scriptMode != SCR_WALK && ac->scriptMode != SCR_LEAD) return;
   }
   switch (ac->scriptMode) {
   case SCR_HELD:
   case SCR_PERCH:
   case SCR_FLY:
      return;
   case SCR_STAND:
      if (!ac->arrived && !isnan(ac->goal[3])) {
         float d = wrap_angle(ac->goal[3] - ac->heading);
         if (fabsf(d) < 0.05f) ac->arrived = 1;
         turn_towards(ac, sinf(ac->goal[3]), -cosf(ac->goal[3]), dt, TURN_SPEED);
      }
      if (ac->overrideAnim < 0 && ac->state != ST_DEAD) start_anim(ac, ac->anims[AN_IDLE]);
      return;
   case SCR_WALK:
   case SCR_LEAD: {
      float speed = ac->run ? RUN_SPEED : WALK_SPEED;
      if (ac->scriptMode == SCR_LEAD) {
         // Wait for the player to catch up, facing them.
         float gx = ac->goal[0] - ac->pos[0], gz = ac->goal[2] - ac->pos[2];
         float toGoal = sqrtf(gx * gx + gz * gz);
         float playerToGoal = hypotf(ac->goal[0] - pl->feet[0], ac->goal[2] - pl->feet[2]);
         if (playerDist > 9.0f && playerToGoal > toGoal) {
            start_anim(ac, ac->anims[AN_IDLE]);
            turn_towards(ac, px, pz, dt, TURN_SPEED);
            return;
         }
      }
      if (walk_path(a, ac, t, o, speed, dt)) {
         ac->arrived = 1;
         ac->scriptMode = SCR_STAND;
         start_anim(ac, ac->anims[AN_IDLE]);
      }
      return;
   }
   case SCR_FOLLOW: {
      ac->repath -= dt;
      // Two following at once (Ralof and Hadvar to the keep) keep apart: one a little further back.
      float keep = 3.2f + (float)(i & 1) * 1.6f;
      if (playerDist > keep) {
         if (ac->repath <= 0.0f || ac->pathAt >= ac->pathCount) {
            plan_path(a, ac, pl->feet);
            ac->repath = 1.0f;
         }
         if (playerDist > 40.0f) { // left far behind: catch up out of sight
            float back[3] = {pl->feet[0] - sinf(pl->yaw) * 3.0f, pl->feet[1], pl->feet[2] + cosf(pl->yaw) * 3.0f};
            memcpy(ac->pos, back, 12);
            float g = ground_under(t, o, back[0], back[2], back[1] + 2.0f);
            if (!isnan(g)) ac->pos[1] = g;
            ac->pathCount = 0;
            return;
         }
         walk_path(a, ac, t, o, playerDist > 8.0f ? RUN_SPEED : WALK_SPEED, dt);
      } else {
         start_anim(ac, ac->anims[AN_IDLE]);
         if (playerDist > 1.5f) turn_towards(ac, px, pz, dt, TURN_SPEED);
      }
      return;
   }
   }
}
