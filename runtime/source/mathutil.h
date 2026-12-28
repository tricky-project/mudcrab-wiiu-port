// Small matrix helpers. Matrices are column-major, matching GLSL std140 mat4.
#pragma once
#include <math.h>

typedef struct { float m[16]; } Mat4;

static Mat4 mat_mul(Mat4 a, Mat4 b)
{
   Mat4 r;
   for (int c = 0; c < 4; c++)
      for (int row = 0; row < 4; row++) {
         float s = 0.0f;
         for (int k = 0; k < 4; k++) s += a.m[k * 4 + row] * b.m[c * 4 + k];
         r.m[c * 4 + row] = s;
      }
   return r;
}

static Mat4 mat_perspective(float fovy, float aspect, float near, float far)
{
   float f = 1.0f / tanf(fovy * 0.5f);
   Mat4 r = {{0}};
   r.m[0] = f / aspect;
   r.m[5] = f;
   r.m[10] = (far + near) / (near - far);
   r.m[11] = -1.0f;
   r.m[14] = 2.0f * far * near / (near - far);
   return r;
}

static Mat4 mat_ortho(float l, float r_, float b, float t, float n, float f)
{
   Mat4 r = {{0}};
   r.m[0] = 2.0f / (r_ - l);
   r.m[5] = 2.0f / (t - b);
   r.m[10] = -2.0f / (f - n);
   r.m[12] = -(r_ + l) / (r_ - l);
   r.m[13] = -(t + b) / (t - b);
   r.m[14] = -(f + n) / (f - n);
   r.m[15] = 1.0f;
   return r;
}

static Mat4 mat_look(const float eye[3], const float fwd[3], const float upHint[3])
{
   float f[3] = {fwd[0], fwd[1], fwd[2]};
   float fl = sqrtf(f[0] * f[0] + f[1] * f[1] + f[2] * f[2]);
   for (int i = 0; i < 3; i++) f[i] /= fl;
   float s[3] = {f[1] * upHint[2] - f[2] * upHint[1], f[2] * upHint[0] - f[0] * upHint[2],
                 f[0] * upHint[1] - f[1] * upHint[0]};
   float sl = sqrtf(s[0] * s[0] + s[1] * s[1] + s[2] * s[2]);
   for (int i = 0; i < 3; i++) s[i] /= sl;
   float u[3] = {s[1] * f[2] - s[2] * f[1], s[2] * f[0] - s[0] * f[2], s[0] * f[1] - s[1] * f[0]};
   Mat4 r = {{0}};
   r.m[0] = s[0]; r.m[4] = s[1]; r.m[8] = s[2];
   r.m[1] = u[0]; r.m[5] = u[1]; r.m[9] = u[2];
   r.m[2] = -f[0]; r.m[6] = -f[1]; r.m[10] = -f[2];
   r.m[12] = -(s[0] * eye[0] + s[1] * eye[1] + s[2] * eye[2]);
   r.m[13] = -(u[0] * eye[0] + u[1] * eye[1] + u[2] * eye[2]);
   r.m[14] = f[0] * eye[0] + f[1] * eye[1] + f[2] * eye[2];
   r.m[15] = 1.0f;
   return r;
}


// Frustum planes (a, b, c, d), pointing inwards, from a column-major view-projection matrix.
static inline void frustum_planes(const Mat4 *m, float planes[6][4])
{
   for (int i = 0; i < 3; i++)
      for (int k = 0; k < 4; k++) {
         float rowW = m->m[k * 4 + 3], rowI = m->m[k * 4 + i];
         planes[i * 2][k] = rowW + rowI;
         planes[i * 2 + 1][k] = rowW - rowI;
      }
   for (int p = 0; p < 6; p++) {
      float len = sqrtf(planes[p][0] * planes[p][0] + planes[p][1] * planes[p][1] + planes[p][2] * planes[p][2]);
      if (len > 0.0f)
         for (int k = 0; k < 4; k++) planes[p][k] /= len;
   }
}

static inline int sphere_in_frustum(float planes[6][4], const float c[3], float radius)
{
   for (int p = 0; p < 6; p++)
      if (planes[p][0] * c[0] + planes[p][1] * c[1] + planes[p][2] * c[2] + planes[p][3] < -radius) return 0;
   return 1;
}
