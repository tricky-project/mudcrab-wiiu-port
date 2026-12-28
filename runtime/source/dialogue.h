// Dialogue: what Skyrim's people say (greetings, idle chatter, combat shouts) and what the
// player can ask them, with their voices and subtitles. The packer has already worked out
// which of Skyrim's lines each NPC can say; the few conditions that change while playing
// are checked here.
#pragma once
#include <stdint.h>

#include "actors.h"

typedef struct {
   uint32_t text;
   uint16_t response, emotion;
} DlgLine;

typedef struct {
   uint32_t voice, firstLine;
   uint16_t lineCount, flags;   // 1 goodbye, 2 random, 4 say once
   uint32_t firstCond;
   uint16_t condCount, choiceCount;
   uint32_t firstChoice;
} DlgInfo;

typedef struct {
   uint8_t func, op, orNext, runOn;
   float value;
} DlgCond;

typedef struct {
   uint32_t prompt, firstInfo, infoCount;
} DlgTopic;

typedef struct {
   uint32_t name, voice;
   uint32_t say[SAY_CATEGORIES][2];   // first, count (list entries: infos)
   uint32_t topics[2];                // first, count (list entries: topics)
} DlgActor;

typedef struct {
   int loaded;
   char *strings;
   uint32_t stringBytes, lineCount, infoCount, condCount, topicCount, listCount, actorCount;
   DlgLine *lines;
   DlgInfo *infos;
   DlgCond *conds;
   DlgTopic *topics;
   uint32_t *list;
   DlgActor *actors;
   uint8_t *said;    // per info: said once already
   char root[192];   // sd:/wiiu/mudcrab
} Dialogue;

// The state of the world the conditions look at.
typedef struct {
   float hour;
   int playerWeaponOut;
} DlgWorld;

const char *dialogue_load(Dialogue *d, const char *sdRoot, const char *file);
void dialogue_free(Dialogue *d);
const char *dialogue_text(const Dialogue *d, uint32_t offset);
// An NPC's name ("" when unknown).
const char *dialogue_name(const Dialogue *d, int actor);
// The response NPC `actor` would give in `say`, or -1.
int dialogue_pick(Dialogue *d, int actor, SayCategory say, const Actor *ac, const DlgWorld *w);
// The response to player topic `topic`, or -1 when nothing would be said.
int dialogue_pick_topic(Dialogue *d, uint32_t topic, const Actor *ac, const DlgWorld *w);

// One NPC speaking a response, line by line.
typedef struct {
   int actor, info, line;
   float left;        // seconds left of the current line
   unsigned token;    // voice being loaded
   int loading;
   float waited;
} Speech;

void speech_start(Dialogue *d, Speech *s, int actor, int info);
// Returns 1 while speaking. `volume` 0..1 and `pan` -1..1 place the voice.
int speech_update(Dialogue *d, Speech *s, float dt, float volume, float pan);
void speech_stop(Speech *s);
// The line being spoken now, or NULL.
const char *speech_subtitle(const Dialogue *d, const Speech *s);

// A conversation with the player: a greeting, then a menu of things to ask, answers, and
// goodbye.
#define CONV_OPTIONS 26
typedef struct {
   int active, actor;
   int menu;                    // 1: the player is choosing
   int ending;                  // saying goodbye
   uint32_t options[CONV_OPTIONS];
   int optionInfo[CONV_OPTIONS];
   int optionCount, selected;
   int choicesFrom;             // info whose follow-ups are offered (-1: the NPC's topics)
   int canTrade;                // a merchant whose shop is open: offer to trade
   int wantsTrade;              // the player asked to trade (the game opens the barter screen)
   Speech speech;
} Conversation;
#define CONV_TRADE 0xFFFFFFFEu

void conversation_start(Dialogue *d, Conversation *c, int actor, Actor *ac, const DlgWorld *w);
// Picks menu option `option` (the last one is "Goodbye").
void conversation_choose(Dialogue *d, Conversation *c, int option, Actor *ac, const DlgWorld *w);
// Returns 0 when the conversation is over.
int conversation_update(Dialogue *d, Conversation *c, Actor *ac, const DlgWorld *w, float dt, float volume);
const char *conversation_option(const Dialogue *d, const Conversation *c, int option);
