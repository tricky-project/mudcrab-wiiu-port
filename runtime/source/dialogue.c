#include "dialogue.h"

#include "gfx.h"
#include "music.h"

#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define DIALOGUE_VERSION 1

enum { RT_RANDOM = 1, RT_HOUR = 2, RT_WEAPON_OUT = 3, RT_IN_COMBAT = 4, RT_HEALTH = 5, RT_TALKED = 7, RT_SERVICES = 8 };

static uint16_t be16(const uint8_t *p) { return (uint16_t)((p[0] << 8) | p[1]); }

const char *dialogue_load(Dialogue *d, const char *sdRoot, const char *file)
{
   static char error[160];
   memset(d, 0, sizeof(*d));
   snprintf(d->root, sizeof(d->root), "%s/wiiu/mudcrab", sdRoot);
   char path[256];
   snprintf(path, sizeof(path), "%s/%s", d->root, file);
   uint32_t size = 0;
   uint8_t *data = read_file_progress(path, &size, NULL, 0, 0, NULL);
   if (!data) return NULL; // no dialogue packed
   const char *fail = NULL;
   if (size < 64 || memcmp(data, "MCWD", 4) != 0 || be32(data + 4) != DIALOGUE_VERSION) {
      snprintf(error, sizeof(error), "%s is from an older packer: run wiiu-pack again", file);
      fail = error;
      goto done;
   }
   d->stringBytes = be32(data + 8);
   d->lineCount = be32(data + 12);
   d->infoCount = be32(data + 16);
   d->condCount = be32(data + 20);
   d->topicCount = be32(data + 24);
   d->listCount = be32(data + 28);
   d->actorCount = be32(data + 32);
   uint32_t actorBytes = (2 + SAY_CATEGORIES * 2 + 2) * 4;
   uint64_t need = 64 + ((d->stringBytes + 3) & ~3u) + (uint64_t)d->lineCount * 8 + (uint64_t)d->infoCount * 24 +
                   (uint64_t)d->condCount * 12 + (uint64_t)d->topicCount * 12 + (uint64_t)d->listCount * 4 +
                   (uint64_t)d->actorCount * actorBytes;
   if (need > size) {
      snprintf(error, sizeof(error), "%s is truncated; copy it to the SD card again", file);
      fail = error;
      goto done;
   }
   d->strings = malloc(d->stringBytes + 1);
   d->lines = calloc(d->lineCount + 1, sizeof(DlgLine));
   d->infos = calloc(d->infoCount + 1, sizeof(DlgInfo));
   d->conds = calloc(d->condCount + 1, sizeof(DlgCond));
   d->topics = calloc(d->topicCount + 1, sizeof(DlgTopic));
   d->list = calloc(d->listCount + 1, sizeof(uint32_t));
   d->actors = calloc(d->actorCount + 1, sizeof(DlgActor));
   d->said = calloc(d->infoCount + 1, 1);
   if (!d->strings || !d->lines || !d->infos || !d->conds || !d->topics || !d->list || !d->actors || !d->said) {
      fail = "Out of memory for dialogue";
      goto done;
   }
   const uint8_t *p = data + 64;
   memcpy(d->strings, p, d->stringBytes);
   d->strings[d->stringBytes] = 0;
   p += (d->stringBytes + 3) & ~3u;
   for (uint32_t i = 0; i < d->lineCount; i++, p += 8) d->lines[i] = (DlgLine){be32(p), be16(p + 4), be16(p + 6)};
   for (uint32_t i = 0; i < d->infoCount; i++, p += 24)
      d->infos[i] = (DlgInfo){be32(p), be32(p + 4), be16(p + 8), be16(p + 10), be32(p + 12), be16(p + 16), be16(p + 18), be32(p + 20)};
   for (uint32_t i = 0; i < d->condCount; i++, p += 12) d->conds[i] = (DlgCond){p[0], p[1], p[2], p[3], bef(p + 4)};
   for (uint32_t i = 0; i < d->topicCount; i++, p += 12) d->topics[i] = (DlgTopic){be32(p), be32(p + 4), be32(p + 8)};
   for (uint32_t i = 0; i < d->listCount; i++, p += 4) d->list[i] = be32(p);
   for (uint32_t i = 0; i < d->actorCount; i++) {
      DlgActor *a = &d->actors[i];
      a->name = be32(p);
      a->voice = be32(p + 4);
      p += 8;
      for (int k = 0; k < SAY_CATEGORIES; k++, p += 8) {
         a->say[k][0] = be32(p);
         a->say[k][1] = be32(p + 4);
      }
      a->topics[0] = be32(p);
      a->topics[1] = be32(p + 4);
      p += 8;
   }
   // Keep every index inside its table.
   for (uint32_t i = 0; i < d->infoCount; i++) {
      DlgInfo *in = &d->infos[i];
      if (in->firstLine + in->lineCount > d->lineCount) in->lineCount = 0;
      if (in->firstCond + in->condCount > d->condCount) in->condCount = 0;
      if (in->firstChoice + in->choiceCount > d->listCount) in->choiceCount = 0;
   }
   for (uint32_t i = 0; i < d->topicCount; i++)
      if (d->topics[i].firstInfo + d->topics[i].infoCount > d->listCount) d->topics[i].infoCount = 0;
   for (uint32_t i = 0; i < d->actorCount; i++) {
      DlgActor *a = &d->actors[i];
      for (int k = 0; k < SAY_CATEGORIES; k++)
         if (a->say[k][0] + a->say[k][1] > d->listCount) a->say[k][1] = 0;
      if (a->topics[0] + a->topics[1] > d->listCount) a->topics[1] = 0;
   }
   d->loaded = 1;
done:
   free(data);
   if (fail) {
      dialogue_free(d);
      return fail;
   }
   return NULL;
}

void dialogue_free(Dialogue *d)
{
   free(d->strings);
   free(d->lines);
   free(d->infos);
   free(d->conds);
   free(d->topics);
   free(d->list);
   free(d->actors);
   free(d->said);
   memset(d, 0, sizeof(*d));
}

const char *dialogue_text(const Dialogue *d, uint32_t offset)
{
   if (!d->loaded || offset >= d->stringBytes) return "";
   return d->strings + offset;
}

const char *dialogue_name(const Dialogue *d, int actor)
{
   if (!d->loaded || actor < 0 || (uint32_t)actor >= d->actorCount) return "";
   return dialogue_text(d, d->actors[actor].name);
}

static float runtime_value(const DlgCond *c, const Actor *ac, const DlgWorld *w)
{
   switch (c->func) {
   case RT_RANDOM: return (float)(rand() % 100);
   case RT_HOUR: return w->hour;
   case RT_WEAPON_OUT: return c->runOn ? (float)w->playerWeaponOut : (float)(ac && ac->weaponOut);
   case RT_IN_COMBAT: return (float)(ac && ac->hostile);
   case RT_HEALTH: return ac && ac->maxHealth > 0 ? ac->health / ac->maxHealth : 1.0f;
   case RT_TALKED: return (float)(ac && ac->talkedToPlayer);
   case RT_SERVICES: return (w->hour >= 8.0f && w->hour < 20.0f) ? 1.0f : 0.0f;
   default: return 0.0f;
   }
}

static int compare(float v, int op, float to)
{
   switch (op) {
   case 0: return v == to;
   case 1: return v != to;
   case 2: return v > to;
   case 3: return v >= to;
   case 4: return v < to;
   case 5: return v <= to;
   default: return 0;
   }
}

static int passes(const Dialogue *d, const DlgInfo *in, const Actor *ac, const DlgWorld *w)
{
   // Groups of OR'd conditions, all of which must hold.
   uint32_t i = 0;
   while (i < in->condCount) {
      int ok = 0;
      for (;;) {
         const DlgCond *c = &d->conds[in->firstCond + i];
         if (!ok && compare(runtime_value(c, ac, w), c->op, c->value)) ok = 1;
         i++;
         if (!c->orNext || i >= in->condCount) break;
      }
      if (!ok) return 0;
   }
   return 1;
}

// The first response that holds, or a random one among the "random" responses that hold.
static int choose(Dialogue *d, uint32_t first, uint32_t count, const Actor *ac, const DlgWorld *w)
{
   int found = -1, randomCount = 0;
   int pool[32];
   for (uint32_t k = 0; k < count; k++) {
      uint32_t i = d->list[first + k];
      if (i >= d->infoCount) continue;
      const DlgInfo *in = &d->infos[i];
      if (!in->lineCount || ((in->flags & 4) && d->said[i])) continue;
      if (!passes(d, in, ac, w)) continue;
      if (found < 0) {
         found = (int)i;
         if (!(in->flags & 2)) return found;
      }
      if ((in->flags & 2) && randomCount < 32) pool[randomCount++] = (int)i;
      else if (found >= 0 && randomCount > 0) break; // the run of random responses has ended
   }
   if (randomCount > 0) return pool[rand() % randomCount];
   return found;
}

int dialogue_pick(Dialogue *d, int actor, SayCategory say, const Actor *ac, const DlgWorld *w)
{
   if (!d->loaded || actor < 0 || (uint32_t)actor >= d->actorCount) return -1;
   const DlgActor *a = &d->actors[actor];
   return choose(d, a->say[say][0], a->say[say][1], ac, w);
}

int dialogue_pick_topic(Dialogue *d, uint32_t topic, const Actor *ac, const DlgWorld *w)
{
   if (!d->loaded || topic >= d->topicCount) return -1;
   return choose(d, d->topics[topic].firstInfo, d->topics[topic].infoCount, ac, w);
}

// ---------------------------------------------------------------------------------------
// Speaking

static void start_line(Dialogue *d, Speech *s)
{
   const DlgInfo *in = &d->infos[s->info];
   const DlgLine *l = &d->lines[in->firstLine + s->line];
   const char *text = dialogue_text(d, l->text);
   // Without a voice, as long as it takes to read.
   s->left = 1.2f + 0.065f * (float)strlen(text);
   s->loading = 0;
   s->token = 0;
   const char *folder = dialogue_text(d, d->actors[s->actor].voice);
   if (folder[0]) {
      char path[320];
      snprintf(path, sizeof(path), "%s/voice/%s/%08x_%u.ogg", d->root, folder, (unsigned)in->voice, (unsigned)l->response);
      s->token = voice_request(path);
      s->loading = s->token != 0;
      s->waited = 0.0f;
   }
}

void speech_start(Dialogue *d, Speech *s, int actor, int info)
{
   memset(s, 0, sizeof(*s));
   s->actor = actor;
   s->info = -1;
   if (!d->loaded || info < 0 || (uint32_t)info >= d->infoCount || !d->infos[info].lineCount) return;
   s->info = info;
   if (d->infos[info].flags & 4) d->said[info] = 1;
   start_line(d, s);
}

int speech_update(Dialogue *d, Speech *s, float dt, float volume, float pan)
{
   if (s->info < 0) return 0;
   if (s->loading) {
      float len = voice_poll(s->token, volume, pan);
      s->waited += dt;
      if (len > 0.0f) {
         s->left = len + 0.25f;
         s->loading = 0;
      } else if (len < 0.0f || s->waited > 1.5f) {
         s->loading = 0; // no voice: subtitles only
      }
      return 1;
   }
   voice_place(volume, pan);
   s->left -= dt;
   if (s->left > 0.0f) return 1;
   s->line++;
   if (s->line >= d->infos[s->info].lineCount) {
      s->info = -1;
      return 0;
   }
   start_line(d, s);
   return 1;
}

void speech_stop(Speech *s)
{
   if (s->info >= 0) voice_stop();
   s->info = -1;
}

const char *speech_subtitle(const Dialogue *d, const Speech *s)
{
   if (s->info < 0 || !d->loaded) return NULL;
   const DlgInfo *in = &d->infos[s->info];
   if (s->line >= in->lineCount) return NULL;
   const char *t = dialogue_text(d, d->lines[in->firstLine + s->line].text);
   return t[0] ? t : NULL;
}

// ---------------------------------------------------------------------------------------
// Conversations

static void build_menu(Dialogue *d, Conversation *c, const Actor *ac, const DlgWorld *w)
{
   c->optionCount = 0;
   c->selected = 0;
   uint32_t first, count;
   if (c->choicesFrom >= 0 && d->infos[c->choicesFrom].choiceCount > 0) {
      first = d->infos[c->choicesFrom].firstChoice;
      count = d->infos[c->choicesFrom].choiceCount;
   } else {
      first = d->actors[c->actor].topics[0];
      count = d->actors[c->actor].topics[1];
   }
   for (uint32_t k = 0; k < count && c->optionCount < CONV_OPTIONS - 1; k++) {
      uint32_t t = d->list[first + k];
      int info = dialogue_pick_topic(d, t, ac, w);
      if (info < 0) continue;
      c->options[c->optionCount] = t;
      c->optionInfo[c->optionCount] = info;
      c->optionCount++;
   }
   if (c->canTrade && c->choicesFrom < 0) {
      c->options[c->optionCount] = CONV_TRADE;
      c->optionInfo[c->optionCount] = -1;
      c->optionCount++;
   }
   c->options[c->optionCount] = 0xFFFFFFFFu; // Goodbye
   c->optionInfo[c->optionCount] = -1;
   c->optionCount++;
   c->menu = 1;
}

void conversation_start(Dialogue *d, Conversation *c, int actor, Actor *ac, const DlgWorld *w)
{
   int canTrade = c->canTrade;
   memset(c, 0, sizeof(*c));
   c->canTrade = canTrade; // set by the caller before starting
   c->active = 1;
   c->actor = actor;
   c->choicesFrom = -1;
   c->speech.info = -1;
   ac->talking = 1;
   int info = dialogue_pick(d, actor, SAY_GREET_TALK, ac, w);
   if (info >= 0) speech_start(d, &c->speech, actor, info);
   ac->talkedToPlayer = 1;
   ac->sinceSpoke = 0.0f;
   if (info < 0) build_menu(d, c, ac, w);
}

void conversation_choose(Dialogue *d, Conversation *c, int option, Actor *ac, const DlgWorld *w)
{
   if (!c->menu || option < 0 || option >= c->optionCount) return;
   if (c->options[option] == CONV_TRADE) {
      c->wantsTrade = 1; // the menu stays up for when trading is done
      return;
   }
   c->menu = 0;
   if (c->options[option] == 0xFFFFFFFFu) {
      c->ending = 1;
      int info = dialogue_pick(d, c->actor, SAY_GOODBYE, ac, w);
      speech_start(d, &c->speech, c->actor, info);
      return;
   }
   int info = c->optionInfo[option];
   c->choicesFrom = info;
   if (info >= 0 && (d->infos[info].flags & 1)) c->ending = 1; // the answer ends the conversation
   speech_start(d, &c->speech, c->actor, info);
}

int conversation_update(Dialogue *d, Conversation *c, Actor *ac, const DlgWorld *w, float dt, float volume)
{
   if (!c->active) return 0;
   if (ac->state == ST_DEAD || ac->hostile || ac->state == ST_FLEE) {
      speech_stop(&c->speech);
      c->active = 0;
      ac->talking = 0;
      return 0;
   }
   if (speech_update(d, &c->speech, dt, volume, 0.0f)) return 1;
   if (c->ending) {
      c->active = 0;
      ac->talking = 0;
      return 0;
   }
   if (!c->menu) build_menu(d, c, ac, w);
   return 1;
}

const char *conversation_option(const Dialogue *d, const Conversation *c, int option)
{
   if (option < 0 || option >= c->optionCount) return "";
   if (c->options[option] == 0xFFFFFFFFu) return "Goodbye.";
   if (c->options[option] == CONV_TRADE) return "Let me see what you have for sale.";
   return dialogue_text(d, d->topics[c->options[option]].prompt);
}
