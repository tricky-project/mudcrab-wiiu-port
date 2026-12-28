// Things to carry: Skyrim's weapons, armour, potions, food and odds and ends (items.bin), the
// player's inventory, and the merchants' shops (<area>shops.bin).
#pragma once
#include <stdint.h>

enum { ITEM_WEAPON = 1, ITEM_ARMOUR, ITEM_POTION, ITEM_FOOD, ITEM_INGREDIENT, ITEM_BOOK, ITEM_MISC, ITEM_GOLD };
enum { RESTORE_NONE, RESTORE_HEALTH, RESTORE_MAGICKA, RESTORE_STAMINA };

typedef struct {
   uint32_t form, name;
   uint8_t kind, restores;
   uint16_t variant;
   uint32_t value;
   float weight, power, magnitude;
   uint32_t slots, firstKeyword, keywordCount;
} Item;

typedef struct {
   int loaded;
   char *strings;
   uint32_t stringBytes, count, keywordCount;
   Item *items;
   uint32_t *keywords;
} ItemTable;

extern ItemTable gItems;

const char *items_load(const char *sdRoot);
void items_free(void);
const char *item_name(int item);
int item_by_form(uint32_t form);    // -1 if unknown
int item_has_keyword(int item, uint32_t keyword);

// The player's things.
#define INV_MAX 256
typedef struct {
   int item;
   uint32_t count;
   int equipped;
} InvEntry;

typedef struct {
   InvEntry entries[INV_MAX];
   int count;
   uint32_t gold;
   int weapon;              // equipped weapon item, -1 bare-handed (the steel sword is the start)
} Inventory;

void inv_clear(Inventory *inv);
void inv_add(Inventory *inv, int item, uint32_t count);
int inv_remove(Inventory *inv, int item, uint32_t count); // returns how many were removed
uint32_t inv_count(const Inventory *inv, int item);
float inv_weight(const Inventory *inv);
float inv_armour(const Inventory *inv);   // total armour rating worn
// Equips (or takes off) the item in entry `e`. Armour in the same body slots comes off.
void inv_toggle_equip(Inventory *inv, int e);
float inv_weapon_damage(const Inventory *inv);
uint32_t inv_weapon_variant(const Inventory *inv);
// The starting kit: steel sword, armour, a few potions and 100 gold.
void inv_starting_kit(Inventory *inv);

// A merchant's shop.
typedef struct {
   uint32_t flags;       // 1 sells, 2 buys everything except the listed kinds
   uint8_t opens, closes;
   uint32_t gold;
   uint32_t firstKeyword, keywordCount;
   uint32_t firstStock, stockCount;
   int dropWeapon;       // what they leave behind when they fall
   uint32_t dropGold;
   int looted;
} Shop;

typedef struct {
   int loaded;
   uint32_t count, listCount;
   Shop *shops;
   uint32_t *list;
   uint32_t *stock;      // per shop entry: item, count (a working copy that changes as you trade)
} Shops;

const char *shops_load(Shops *s, const char *sdRoot, const char *file);
void shops_free(Shops *s);
int shop_sells(const Shops *s, int actor);
int shop_buys(const Shops *s, int actor, int item);
uint32_t price_buy(int item);
uint32_t price_sell(int item);

// ---------------------------------------------------------------------------------------
// Loot: chests, barrels and sacks to search, and things lying about to pick up
// (<area>_loot.bin). Found in the world by their reference (objects_named).

typedef struct {
   uint32_t reference;
   int container;        // 1: search it; 0: an item lying about (picked up whole)
   int web;              // a cobweb: burnt away by fire, nothing else
   uint32_t gold;
   char name[32];
   uint32_t firstItem, itemCount; // into LootTable.items: (item, count) pairs
   int instance;         // its placed object, -1 if not packed
   int taken;            // searched, or picked up
} LootEntry;

// A lever or pull chain and the gates it works.
typedef struct {
   uint32_t reference, firstChild, childCount;
   int instance;
   int pulled;
} LootLever;

typedef struct {
   int loaded;
   uint32_t count, itemWords;
   LootEntry *entries;
   uint32_t *items;
   uint32_t leverCount, childCount;
   LootLever *levers;
   uint32_t *children;   // gate references
} LootTable;

const char *loot_load(LootTable *l, const char *sdRoot, const char *file);
void loot_free(LootTable *l);

// Everything the player has searched or picked up anywhere (kept in saves).
#define LOOT_TAKEN_MAX 8192
extern uint32_t gLootTaken[LOOT_TAKEN_MAX];
extern uint32_t gLootTakenCount;
int loot_was_taken(uint32_t reference);
void loot_mark_taken(uint32_t reference);
