// NPCs: Skyrim's people where Skyrim places them, wearing their outfits and carrying their
// weapons, playing Skyrim's animations, wandering a little around where they stand, and
// fighting, fleeing or falling when the player attacks. The same code poses and draws the
// player's first-person arms (player.bin).
#pragma once
#include <gx2/texture.h>
#include <gx2r/buffer.h>
#include <whb/gfx.h>
#include <stdint.h>

#include "gfx.h"
#include "mathutil.h"
#include "objects.h"
#include "terrain.h"

struct NavMesh;

#define ACT_MAX_PART_BONES 80
#define ACT_ANIMS 16
#define ACT_PATH 48    // corners of a walked path
#define ACT_FLY 24     // points of a flight

// Animation slots (actors.bin, see the packer's actors.rs).
enum {
   AN_IDLE, AN_WALK, AN_VAR_A, AN_VAR_B, AN_COMBAT_IDLE, AN_RUN, AN_ATTACK, AN_POWER, AN_STAGGER, AN_DEATH,
   AN_BLEEDOUT, AN_COWER, AN_DRAW, AN_BLOCK, AN_COMBAT_WALK, AN_SPARE
};
// Named bones of a skeleton.
enum { BONE_WEAPON, BONE_SHEATH, BONE_LMAGIC, BONE_CAMERA, BONE_HEAD, BONE_SPINE2, BONE_RHAND, BONE_LHAND, BONE_NAMED };

#define ACTF_WANDERS 1
#define ACTF_FIGHTS 2
#define ACTF_GUARD 4
#define ACTF_CHILD 8
#define ACTF_ESSENTIAL 16
#define ACTF_FEMALE 32
#define ACTF_SITS 64       // stays seated (the Jarl on his throne)
#define ACTF_HIDDEN 128    // not there until a quest shows them
#define ACTF_CREATURE 256  // a creature (bear, spider, dragon, horse)
#define ACTF_CHARGEN 512   // a race-menu preset: the player as they might look
#define ACTF_AGGRESSIVE 1024 // attacks the player on sight (bandits, bears, spiders, wolves)
#define ACT_CREATURE_KIND(flags) (((flags) >> 12) & 15) // 1 dragon, 2 bear, 3 spider, 4 wolf, 5 horse, 6 draugr, 7 skeever

#define PARTF_DOUBLE_SIDED 1
#define PARTF_WEAPON_DRAWN 4
#define PARTF_WEAPON_SHEATHED 8
#define PARTF_TINT_SKIN (1u << 16) // overlaid with the actor's skin tone
#define PARTF_TINT_HAIR (1u << 17) // multiplied by the actor's hair colour

// Damage kinds.
#define DMG_FIRE 1
#define DMG_POWER 2
#define DMG_BLOCKED 4   // the blow met a raised guard
#define DMG_FROST 8     // Frostbite, Frost Breath: slows them for a while
#define DMG_SHOCK 16    // Sparks
#define DMG_SPELL (DMG_FIRE | DMG_FROST | DMG_SHOCK)

typedef enum {
   ST_IDLE, ST_WALK, ST_VARIATION, ST_TALK, ST_COMBAT, ST_FLEE, ST_COWER, ST_STAGGER, ST_BLEEDOUT, ST_DEAD
} ActState;

// What someone says something about (dialogue categories, see the packer's dialogue.rs).
typedef enum {
   SAY_GREET, SAY_GREET_TALK, SAY_GOODBYE, SAY_IDLE, SAY_HIT, SAY_ATTACK, SAY_POWER, SAY_DEATH, SAY_FLEE,
   SAY_BLEEDOUT, SAY_ALARM, SAY_CALM, SAY_BLOCK, SAY_CATEGORIES
} SayCategory;

typedef struct {
   int32_t parent;
   float t[3], r[4], s;
   uint32_t flags;   // 1 left arm, 2 right arm
} ActBone;

// The bones a body falls by (pelvis, spine, head; upper arm, forearm, hand; thigh, calf,
// foot), 0xFFFFFFFF when the skeleton has none (creatures).
#define RAG_BONES 15

typedef struct {
   uint32_t boneCount;
   uint32_t named[BONE_NAMED];
   uint32_t rag[RAG_BONES];
   ActBone *bones;
} ActSkeleton;

// A body falling where it was killed: points at its joints pulled down and held together
// (Skyrim's ragdolls, simplified), and the pose it died in.
typedef struct {
   float p[RAG_BONES][3], q[RAG_BONES][3]; // world (render units): now, last step
   float cap[RAG_BONES][3];                // character space when it died
   float rest[32];                         // lengths between linked points (render units)
   float *bind;                            // the pose it died in: bones x 12
   float time, still;
   int settled;
} Ragdoll;

typedef struct {
   uint32_t skeleton, kind, frames, bones;   // kind: 0 loops, 1 plays once
   uint32_t partial, mask[4];                // an overlay that moves only the bones in mask
   float fps, duration;
   int16_t *rot;   // frames x bones x 4
   float *trans;   // frames x bones x 3
} ActAnim;

typedef struct {
   uint32_t texture;
   float alphaCutoff;
   uint32_t flags, boneCount, vertexOffset, vertexCount, indexOffset, indexCount;
   uint32_t *bones;   // skeleton bone of each part bone
   float *binds;      // 12 floats per bone: mesh -> bone at bind time
} ActPart;

typedef struct {
   float home[3], pos[3], heading, scale;
   uint32_t skeleton, firstPart, partCount, anims[ACT_ANIMS], flags, reference;
   float health, maxHealth, damage;
   // Behaviour.
   ActState state, resume;   // resume: what to go back to after a stagger
   float stateTime, nextChange, speed;
   float target[3];
   uint32_t seed;
   float stuckTime;
   int hostile;              // fighting the player
   int weaponOut;
   float attackCooldown, swingTime;
   int swingHit, swingPower;
   float burn, hitFlash;
   float chill;              // > 0: slowed by frost
   float sinceSpoke;         // seconds since they last said something
   int talkedToPlayer;
   int talking;              // in conversation with the player
   // Animation: the clip playing and the one fading out.
   uint32_t anim, prevAnim;
   float animTime, prevTime, blend;
   int visible;
   float *cache;   // the last pose (distant people are re-posed every other or third frame)
   Ragdoll *rag;   // falling where they died (NULL: the death animation)
   int posed;
   int borrowed;             // posed as someone else (armour worn on the player's body)
   uint32_t variant;  // which weapon is in hand (player.bin: one-handed weapons, 0 the steel sword)
   // A patrol (patrols.bin): Skyrim's markers they walk between, in turn.
   uint32_t route, routeCount;
   int routeLoop, routeAt, routeDir;
   float detourTime, detourSide;
   // Quests (quest.c): who this is, and what the script has them do.
   uint32_t base;
   float radius;             // render units the body reaches from the feet (dragons are big)
   uint32_t skin, hair;      // skin tone and hair colour, 0x00RRGGBB (0: none)
   int hidden;               // not in the world until a quest shows them
   int team;                 // TEAM_*: who fights whom
   int foe;                  // the actor they are fighting, -1 the player
   float foeCheck;
   int scripted;             // a quest moves them (no wandering, no greeting)
   int scriptMode;           // SCR_*
   float path[ACT_PATH][3];
   int pathCount, pathAt;
   float goal[4];            // where they are going, and the heading to end with
   int run;
   float repath;             // seconds until the path is worked out again (following)
   int overrideAnim;         // a named clip played instead of the idle (-1 none)
   int overrideOnce;
   float flyPoints[ACT_FLY][3];
   int flyCount, flyAt;      // points of the flight (the first is where it began), segment flown
   float flyU;               // how far along that segment (0..1)
   float flySpeed, pitch, roll;
   int arrived;              // reached the goal (walks) or the last point (flights)
   // Their day (townsfolk, from Skyrim's AI packages): index into Actors.days, -1 none.
   int day, spot, dayState;  // dayState: 0 settled, 1 walking to the spot, 2 leaving
   int dayHidden;            // hidden because they are elsewhere at this hour
   float wanderRadius;       // strolls about home this far (0: the usual)
   // Fighting (round 20): knocked back by a blow, circling the foe between swings, blocking.
   float knock[2];           // render units per second, fading
   float strafeDir, strafeTime;
   float blockTime;          // > 0: guard up (blows do little)
} Actor;

// A person's day: the spot for each hour (255 elsewhere) and the spots.
#define DAY_SLEEP 2
typedef struct {
   uint8_t hours[24];
   uint32_t spotCount;
   float (*spots)[5];        // x, y, z, radius, mode
} ActDay;

enum { TEAM_NONE, TEAM_PLAYER, TEAM_ENEMY, TEAM_WILD };
enum { SCR_STAND, SCR_WALK, SCR_LEAD, SCR_FOLLOW, SCR_HELD, SCR_FLY, SCR_PERCH };

// A clip by name (quests and creatures).
typedef struct {
   uint32_t skeleton, hash, anim;
} ActNamed;

typedef struct {
   int actor;
   SayCategory say;
} ActEvent;

typedef struct {
   int loaded;
   uint32_t skeletonCount, animCount, textureCount, partCount, actorCount, partRefCount;
   ActSkeleton *skeletons;
   ActAnim *anims;
   GX2Texture *textures;
   GX2Texture blank;
   ActPart *parts;
   Actor *actors;
   uint32_t *partRefs;
   ActNamed *named;
   uint32_t namedCount;
   struct NavMesh *nav;   // for paths (may be NULL)
   ActDay *days;
   uint32_t dayCount;
   float *routePoints;  // x, y, z per patrol marker
   uint32_t routePointCount;
   GX2RBuffer vertices;
   uint8_t *indices;

   WHBGfxShaderGroup group;
   uint32_t vsFrame, psFrame, vsSkin, psSkin, samplerUnit;
   GX2Sampler sampler;
   uint8_t *ring;       // skinning uniform blocks: 2 frames x ringSlots x 4 KB
   uint32_t ringSlots, ringNext, ringEnd, ringFrame;
   const void *boundFrame;

   float *world;        // scratch: posed bone matrices (3x4) of one actor, one per core
   uint32_t worldStride;
   void *drawItems;
   uint32_t lastDrawn, lastAnimated;
   ActEvent events[16];
   uint32_t eventHead, eventTail;
   uint32_t composeBase, composeRoom; // actors_compose's own part list, after the file's
   int struck;          // the last one the player hurt, plus one (0: nobody), for the health bar
   float struckAge;     // seconds since
} Actors;

// What the NPCs need to know about the player this frame.
typedef struct {
   float feet[3];
   float yaw;
   int dead;
   int flying;
   int ghost;     // in a scene: people do not push the player about
   int peace;     // a prisoner in a scene (the cart, the block): nobody picks a fight
} ActPlayer;

// One animation in a layered pose: bones whose flags match `mask` (0: all bones) take this
// clip's pose, blended in by `weight`.
typedef struct {
   uint32_t anim;
   float time, weight;
   uint32_t mask;
} ActLayer;

// Loads `file` (e.g. "actors.bin") from sd:/wiiu/mudcrab/. A missing file means no NPCs.
// `t` and `o` (may be NULL) put people on the ground.
const char *actors_load(Actors *a, const char *sdRoot, const char *file, const Terrain *t, Objects *o);
// Moves, animates and fights. Pushes the player out of NPCs (adds to `push`) and returns the
// damage done to the player this frame.
float actors_update(Actors *a, const Terrain *t, Objects *o, const float cam[3], const ActPlayer *player, float dt,
                    float push[3]);
void actors_draw(Actors *a, const void *frame, uint32_t frameSize, Mat4 viewProj, const float cam[3], float maxDistance);
void actors_free(Actors *a);

// The player's attacks. A sword swing hits the nearest NPC in front within `reach` (returns
// its index, or -1); flames burn everyone in a cone (returns how many).
int actors_melee(Actors *a, const float eye[3], const float dir[3], float reach, float damage, int kind);
// What the last actors_melee hit did: 1 it struck flesh, 2 the foe blocked it, 0 nothing.
int actors_melee_result(void);
// The player begins a swing (enemies in front may block it).
void actors_player_swings(Actors *a, const float eye[3], int power);
// `kind`: DMG_FIRE, DMG_FROST or DMG_SHOCK.
int actors_cone(Actors *a, const float eye[3], const float dir[3], float range, float cosAngle, float damage, int kind);
// Unrelenting Force: everyone in the cone is thrown back `force` units per second and staggered.
int actors_shove(Actors *a, const float eye[3], const float dir[3], float range, float cosAngle, float force, float damage);
// The player's third-person body (round 22): actor `dst` made of the file's naked-body pieces
// whose slots are not all in `covered` (Skyrim's body slot bits), and the head (without its
// hair when `covered` has the hair slot). Returns 0 when the file has no pieces (an older pack:
// the body stays as it was, in its clothes).
int actors_compose(Actors *a, int dst, uint32_t covered);
// Armour from its own file worn on another actor: `dst` takes `src`'s place, size and current
// pose (call after `src` was drawn this frame), then draws with it. Returns 0 if their
// skeletons differ.
int actors_borrow_pose(Actors *dst, int di, const Actors *src, int si);
// The one the player last hurt, for the enemy health bar: their index, or -1 once they have been
// left alone for `forget` seconds (or are gone).
int actors_last_struck(const Actors *a, float forget);
// The NPC under the crosshair within `maxDistance`, or -1.
int actors_pick(const Actors *a, const float eye[3], const float dir[3], float maxDistance);
// Everyone calms down (after the player dies or leaves).
void actors_calm(Actors *a);
// Something an NPC wants to say: returns 0 when nothing is waiting.
int actors_pop_event(Actors *a, ActEvent *out);
void actors_say(Actors *a, int actor, SayCategory say);
// Where an NPC's head is (for voices, subtitles and the flames on someone burning).
void actors_head(const Actors *a, int actor, float out[3]);

// ---- Quests ----
uint32_t actors_hash(const char *name);
// The clip `name` for actor i's skeleton, or -1.
int actors_named(const Actors *a, int actor, const char *name);
int actors_find(const Actors *a, uint32_t reference);
// Moves actor `i` and plays clip `slot` (AN_IDLE, AN_RUN...; `restart` starts it over), with no
// behaviour of its own: the player's body in third person.
void actors_drive(Actors *a, int i, const float pos[3], float heading, int slot, int restart, float dt);    // by Skyrim reference, -1 if absent
void actors_show(Actors *a, int i, int shown);
void actors_put(Actors *a, int i, const float pos[3], float heading, const Terrain *t, Objects *o);
// Walks (or runs) to `to` along the navmesh; with `lead`, waits whenever the player falls back.
void actors_walk(Actors *a, int i, const float to[4], int run, int lead);
void actors_follow(Actors *a, int i);       // stays near the player
void actors_stand(Actors *a, int i);         // stops where they are (still scripted)
void actors_release(Actors *a, int i);       // back to their own life
void actors_hold(Actors *a, int i);          // the script places them every frame (in a cart)
void actors_set_pose(Actors *a, int i, const float pos[3], float heading);
// For held actors (cart horses): which of the usual clips plays (AN_WALK, AN_IDLE...).
void actors_set_clip(Actors *a, int i, int slot);
// Plays a named clip (`once`: then back to standing); name NULL or "-" stops it.
void actors_play(Actors *a, int i, const char *name, int once);
void actors_face(Actors *a, int i, const float at[3]);
void actors_set_team(Actors *a, int i, int team);
void actors_set_hostile(Actors *a, int i, int hostile);
void actors_kill(Actors *a, int i);
int actors_dead(const Actors *a, int i);
// Dragons: fly through points (3 floats each) at `speed` units/s; perch at a place.
void actors_fly(Actors *a, int i, const float *points, int count, float speed);
void actors_perch(Actors *a, int i, const float at[4], const char *anim);
// Townsfolk come and go with the hour (their AI packages): call each frame with the time of
// day; `initial` places everyone at once (after loading the area). `look` is the view
// direction (people only pop in and out where the player is not looking).
void actors_schedule(Actors *a, const Terrain *t, Objects *o, float hour, const float cam[3], const float look[3], int initial);

// Hurts actor i (from the world: fire, falling rubble).
void actors_hurt(Actors *a, int i, float damage, int kind);
// Damage from no one (the dragon's fireballs, fire): hurts without turning anyone hostile.
void actors_hurt_by_world(Actors *a, int i, float damage, int kind);

// Layered posing and drawing, for the first-person arms.
void actors_pose(Actors *a, uint32_t skeleton, const ActLayer *layers, int count);
// Bone `bone`'s posed 3x4 matrix (character space, Creation units) after actors_pose.
const float *actors_bone(const Actors *a, uint32_t bone);
// Draws actor `ac`'s parts with the current pose; `rows` places character space in the world.
void actors_draw_posed(Actors *a, const Actor *ac, const float rows[12], const float tint[4], const void *frame,
                       uint32_t frameSize);
