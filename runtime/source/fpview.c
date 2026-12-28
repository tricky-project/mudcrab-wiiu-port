#include "fpview.h"

#include <math.h>
#include <string.h>

// Animation slots in player.bin (the packer's PLAYER_ANIMS).
enum {
   P_IDLE, P_WALK, P_RUN, P_ATTACK_R, P_ATTACK_L, P_POWER, P_BLOCK, P_BLOCK_HIT, P_EQUIP, P_MAGIC_IDLE, P_MAGIC_START,
   P_MAGIC_LOOP, P_MAGIC_RELEASE, P_STAGGER, P_SPRINT, P_MAGIC_EQUIP
};

#define MASK_LEFT 1
#define MASK_RIGHT 2

typedef enum { R_EQUIP, R_READY, R_SWING, R_BLOCK, R_BLOCK_HIT, R_STAGGER } RightState;
typedef enum { L_EQUIP, L_READY, L_START, L_CAST, L_RELEASE } LeftState;

static struct {
   int ready;
   Actors rig;
   // Locomotion under everything.
   float baseTime, walkWeight, runWeight, sprintWeight;
   // The sword arm.
   RightState right;
   uint32_t rightAnim;
   float rightTime, rightWeight;
   int swingPower, swingLanded, swingSide;
   // The spell hand.
   LeftState left;
   uint32_t leftAnim;
   float leftTime;
   int wantCast;
} fp;

static uint32_t slot(int s) { return fp.rig.actors[0].anims[s]; }

const char *fpview_load(const char *sdRoot)
{
   memset(&fp, 0, sizeof(fp));
   const char *e = actors_load(&fp.rig, sdRoot, "player.bin", NULL, NULL);
   if (e) return e;
   if (!fp.rig.loaded || fp.rig.actorCount < 1) return NULL; // not packed: no arms
   fp.rig.actors[0].weaponOut = 1;
   fp.right = R_EQUIP;
   fp.rightAnim = slot(P_EQUIP);
   fp.rightWeight = 1.0f;
   fp.left = L_EQUIP;
   fp.leftAnim = slot(P_MAGIC_EQUIP);
   fp.ready = 1;
   return NULL;
}

int fpview_ready(void) { return fp.ready; }

void fpview_free(void)
{
   actors_free(&fp.rig);
   memset(&fp, 0, sizeof(fp));
}

static void approach(float *v, float target, float rate)
{
   if (*v < target) *v = fminf(target, *v + rate);
   else *v = fmaxf(target, *v - rate);
}

static void right_to(RightState s, int anim)
{
   fp.right = s;
   fp.rightAnim = slot(anim);
   fp.rightTime = 0.0f;
}

void fpview_update(float dt, float moving, int sprint)
{
   if (!fp.ready) return;
   fp.baseTime += dt * (moving > 1.0f ? 1.0f + (moving - 1.0f) * 0.3f : 1.0f);
   approach(&fp.walkWeight, moving > 0.1f ? fminf(1.0f, moving) : 0.0f, dt * 4.0f);
   approach(&fp.runWeight, moving > 1.0f ? fminf(1.0f, moving - 1.0f) : 0.0f, dt * 4.0f);
   approach(&fp.sprintWeight, sprint ? 1.0f : 0.0f, dt * 4.0f);

   fp.rightTime += dt;
   switch (fp.right) {
   case R_EQUIP:
   case R_BLOCK_HIT:
   case R_STAGGER:
      if (fp.rightTime >= fp.rig.anims[fp.rightAnim].duration) right_to(R_READY, P_IDLE);
      break;
   case R_SWING:
      if (fp.rightTime >= fp.rig.anims[fp.rightAnim].duration) right_to(R_READY, P_IDLE);
      break;
   default:
      break;
   }
   // The action layer is fully on while doing something, off when just standing ready.
   approach(&fp.rightWeight, fp.right == R_READY ? 0.0f : 1.0f, dt * 8.0f);

   fp.leftTime += dt;
   switch (fp.left) {
   case L_EQUIP:
      if (fp.leftTime >= fp.rig.anims[fp.leftAnim].duration) {
         fp.left = L_READY;
         fp.leftAnim = slot(P_MAGIC_IDLE);
         fp.leftTime = 0;
      }
      break;
   case L_READY:
      if (fp.wantCast) {
         fp.left = L_START;
         fp.leftAnim = slot(P_MAGIC_START);
         fp.leftTime = 0;
      }
      break;
   case L_START:
      if (!fp.wantCast) {
         fp.left = L_RELEASE;
         fp.leftAnim = slot(P_MAGIC_RELEASE);
         fp.leftTime = 0;
      } else if (fp.leftTime >= fp.rig.anims[fp.leftAnim].duration) {
         fp.left = L_CAST;
         fp.leftAnim = slot(P_MAGIC_LOOP);
         fp.leftTime = 0;
      }
      break;
   case L_CAST:
      if (!fp.wantCast) {
         fp.left = L_RELEASE;
         fp.leftAnim = slot(P_MAGIC_RELEASE);
         fp.leftTime = 0;
      }
      break;
   case L_RELEASE:
      if (fp.leftTime >= fp.rig.anims[fp.leftAnim].duration * 0.6f) {
         fp.left = L_READY;
         fp.leftAnim = slot(P_MAGIC_IDLE);
         fp.leftTime = 0;
      }
      break;
   }
}

int fpview_attack(int power)
{
   // A new swing from the ready stance, or chained off the end of the last one (Skyrim lets the
   // next blow begin as the last one's follow-through starts: light swings flow one into the
   // next, a power attack has a longer recovery).
   float chain = fp.right == R_SWING ? fp.rig.anims[fp.rightAnim].duration * (fp.swingPower ? 0.8f : 0.55f) : 0.0f;
   if (!fp.ready || (fp.right != R_READY && !(fp.right == R_SWING && fp.swingLanded && fp.rightTime > chain)))
      return 0;
   fp.swingPower = power;
   fp.swingLanded = 0;
   fp.swingSide ^= 1;
   right_to(R_SWING, power ? P_POWER : (fp.swingSide ? P_ATTACK_R : P_ATTACK_L));
   return 1;
}

int fpview_swing_lands(int *power)
{
   if (!fp.ready || fp.right != R_SWING || fp.swingLanded) return 0;
   float len = fp.rig.anims[fp.rightAnim].duration;
   if (fp.rightTime < len * (fp.swingPower ? 0.45f : 0.38f)) return 0;
   fp.swingLanded = 1;
   *power = fp.swingPower;
   return 1;
}

int fpview_swinging(void) { return fp.ready && fp.right == R_SWING; }

void fpview_recoil(void)
{
   // The blow met a guard: the swing's follow-through is cut short.
   if (!fp.ready || fp.right != R_SWING) return;
   float len = fp.rig.anims[fp.rightAnim].duration;
   if (fp.rightTime < len * 0.82f) fp.rightTime = len * 0.82f;
}

void fpview_block(int on)
{
   if (!fp.ready) return;
   if (on && fp.right == R_READY) right_to(R_BLOCK, P_BLOCK);
   else if (!on && fp.right == R_BLOCK) right_to(R_READY, P_IDLE);
}

int fpview_blocking(void) { return fp.ready && (fp.right == R_BLOCK || fp.right == R_BLOCK_HIT); }

void fpview_block_hit(void)
{
   if (fp.ready && fp.right == R_BLOCK) right_to(R_BLOCK_HIT, P_BLOCK_HIT);
}

int fpview_cast(int on)
{
   if (!fp.ready) return 0;
   fp.wantCast = on;
   return fp.left == L_CAST || (fp.left == L_START && fp.leftTime > fp.rig.anims[fp.leftAnim].duration * 0.7f);
}

void fpview_set_weapon(int variant)
{
   if (fp.ready) fp.rig.actors[0].variant = variant < 0 ? 0xFFu : (uint32_t)variant;
}

void fpview_stagger(void)
{
   if (!fp.ready || fp.right == R_STAGGER) return;
   right_to(R_STAGGER, P_STAGGER);
}

void fpview_draw(const void *frame, uint32_t frameSize, const float eye[3], float yaw, float pitch, float leftHand[3])
{
   if (!fp.ready) return;
   Actors *a = &fp.rig;
   Actor *ac = &a->actors[0];
   // Locomotion (walk and run blended over the idle), the sword arm's action over that, and
   // the spell hand on top (its bones only).
   ActLayer layers[5];
   int n = 0;
   layers[n++] = (ActLayer){slot(P_IDLE), fp.baseTime, 1.0f, 0};
   if (fp.walkWeight > 0.01f) layers[n++] = (ActLayer){slot(P_WALK), fp.baseTime, fp.walkWeight, 0};
   if (fp.runWeight > 0.01f) layers[n++] = (ActLayer){slot(fp.sprintWeight > 0.5f ? P_SPRINT : P_RUN), fp.baseTime, fp.runWeight, 0};
   if (fp.rightWeight > 0.01f) layers[n++] = (ActLayer){fp.rightAnim, fp.rightTime, fp.rightWeight, fp.right == R_BLOCK || fp.right == R_BLOCK_HIT ? 0 : 0};
   layers[n++] = (ActLayer){fp.leftAnim, fp.leftTime, 1.0f, MASK_LEFT};
   actors_pose(a, ac->skeleton, layers, n);

   // Camera space -> world: Skyrim's first-person camera bone sits at the eye.
   const ActSkeleton *sk = &a->skeletons[ac->skeleton];
   float cx = 0, cy = 0, cz = 120.5f;
   if (sk->named[BONE_CAMERA] != 0xFFFFFFFFu) {
      const float *c = actors_bone(a, sk->named[BONE_CAMERA]);
      cx = c[3];
      cy = c[7];
      cz = c[11];
   }
   float f[3] = {sinf(yaw) * cosf(pitch), sinf(pitch), -cosf(yaw) * cosf(pitch)};
   float r[3] = {cosf(yaw), 0.0f, sinf(yaw)};
   float u[3] = {r[1] * f[2] - r[2] * f[1], r[2] * f[0] - r[0] * f[2], r[0] * f[1] - r[1] * f[0]};
   const float s = ac->scale; // Creation units -> render units
   float rows[12];
   for (int k = 0; k < 3; k++) {
      rows[k * 4 + 0] = r[k] * s;
      rows[k * 4 + 1] = f[k] * s;
      rows[k * 4 + 2] = u[k] * s;
      rows[k * 4 + 3] = eye[k] - (r[k] * cx + f[k] * cy + u[k] * cz) * s;
   }
   if (leftHand) {
      uint32_t b = sk->named[BONE_LMAGIC] != 0xFFFFFFFFu ? sk->named[BONE_LMAGIC] : sk->named[BONE_LHAND];
      if (b != 0xFFFFFFFFu) {
         const float *m = actors_bone(a, b);
         for (int k = 0; k < 3; k++)
            leftHand[k] = rows[k * 4] * m[3] + rows[k * 4 + 1] * m[7] + rows[k * 4 + 2] * m[11] + rows[k * 4 + 3];
      } else {
         for (int k = 0; k < 3; k++) leftHand[k] = eye[k] + f[k] * 0.6f - r[k] * 0.35f - u[k] * 0.3f;
      }
   }
   static const float tint[4] = {1.0f, 1.0f, 1.0f, 1.0f};
   a->boundFrame = (const void *)~(uintptr_t)0; // rebind: the world's passes changed the state
   actors_draw_posed(a, ac, rows, tint, frame, frameSize);
}

#ifdef FPVIEW_DEBUG
Actors *fpview_debug_rig(void) { return &fp.rig; }
#endif
