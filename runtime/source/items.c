#include "items.h"

#include "gfx.h"

#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

ItemTable gItems;

static uint16_t be16(const uint8_t *p) { return (uint16_t)((p[0] << 8) | p[1]); }

const char *items_load(const char *sdRoot)
{
   static char error[160];
   items_free();
   char path[256];
   snprintf(path, sizeof(path), "%s/wiiu/mudcrab/items.bin", sdRoot);
   uint32_t size = 0;
   uint8_t *d = read_file_progress(path, &size, NULL, 0, 0, NULL);
   if (!d) return NULL; // not packed: no inventory beyond the sword
   const char *fail = NULL;
   if (size < 32 || memcmp(d, "MCWI", 4) != 0 || be32(d + 4) != 1) {
      snprintf(error, sizeof(error), "items.bin is from an older packer: run wiiu-pack again");
      fail = error;
      goto done;
   }
   gItems.stringBytes = be32(d + 8);
   gItems.count = be32(d + 12);
   gItems.keywordCount = be32(d + 16);
   if (32ull + gItems.stringBytes + gItems.count * 40ull + gItems.keywordCount * 4ull > size) {
      fail = "items.bin is truncated; copy it to the SD card again";
      goto done;
   }
   gItems.strings = malloc(gItems.stringBytes + 1);
   gItems.items = calloc(gItems.count + 1, sizeof(Item));
   gItems.keywords = calloc(gItems.keywordCount + 1, sizeof(uint32_t));
   if (!gItems.strings || !gItems.items || !gItems.keywords) {
      fail = "Out of memory for items";
      goto done;
   }
   const uint8_t *p = d + 32;
   memcpy(gItems.strings, p, gItems.stringBytes);
   gItems.strings[gItems.stringBytes] = 0;
   p += gItems.stringBytes;
   for (uint32_t i = 0; i < gItems.count; i++, p += 40) {
      Item *it = &gItems.items[i];
      it->form = be32(p);
      it->name = be32(p + 4);
      it->kind = p[8];
      it->restores = p[9];
      it->variant = be16(p + 10);
      it->value = be32(p + 12);
      it->weight = bef(p + 16);
      it->power = bef(p + 20);
      it->magnitude = bef(p + 24);
      it->slots = be32(p + 28);
      it->firstKeyword = be32(p + 32);
      it->keywordCount = be32(p + 36);
      if (it->name >= gItems.stringBytes) it->name = 0;
      if (it->firstKeyword + it->keywordCount > gItems.keywordCount) it->keywordCount = 0;
   }
   for (uint32_t i = 0; i < gItems.keywordCount; i++, p += 4) gItems.keywords[i] = be32(p);
   gItems.loaded = 1;
done:
   free(d);
   if (fail) items_free();
   return fail;
}

void items_free(void)
{
   free(gItems.strings);
   free(gItems.items);
   free(gItems.keywords);
   memset(&gItems, 0, sizeof(gItems));
}

const char *item_name(int item)
{
   if (item < 0 || (uint32_t)item >= gItems.count) return "";
   return gItems.strings + gItems.items[item].name;
}

int item_by_form(uint32_t form)
{
   for (uint32_t i = 0; i < gItems.count; i++)
      if (gItems.items[i].form == form) return (int)i;
   return -1;
}

int item_has_keyword(int item, uint32_t keyword)
{
   const Item *it = &gItems.items[item];
   for (uint32_t k = 0; k < it->keywordCount; k++)
      if (gItems.keywords[it->firstKeyword + k] == keyword) return 1;
   return 0;
}

// ---------------------------------------------------------------------------------------

void inv_clear(Inventory *inv)
{
   memset(inv, 0, sizeof(*inv));
   inv->weapon = -1;
}

static int find_entry(const Inventory *inv, int item)
{
   for (int i = 0; i < inv->count; i++)
      if (inv->entries[i].item == item) return i;
   return -1;
}

void inv_add(Inventory *inv, int item, uint32_t count)
{
   if (item < 0 || (uint32_t)item >= gItems.count || !count) return;
   if (gItems.items[item].kind == ITEM_GOLD) {
      inv->gold += count;
      return;
   }
   int e = find_entry(inv, item);
   if (e >= 0) {
      inv->entries[e].count += count;
      return;
   }
   if (inv->count >= INV_MAX) return;
   inv->entries[inv->count++] = (InvEntry){item, count, 0};
}

int inv_remove(Inventory *inv, int item, uint32_t count)
{
   int e = find_entry(inv, item);
   if (e < 0) return 0;
   InvEntry *en = &inv->entries[e];
   uint32_t n = count < en->count ? count : en->count;
   en->count -= n;
   if (en->count == 0) {
      if (inv->weapon == item) inv->weapon = -1;
      memmove(&inv->entries[e], &inv->entries[e + 1], (size_t)(inv->count - e - 1) * sizeof(InvEntry));
      inv->count--;
   }
   return (int)n;
}

uint32_t inv_count(const Inventory *inv, int item)
{
   int e = find_entry(inv, item);
   return e >= 0 ? inv->entries[e].count : 0;
}

float inv_weight(const Inventory *inv)
{
   float w = 0.0f;
   for (int i = 0; i < inv->count; i++) w += gItems.items[inv->entries[i].item].weight * (float)inv->entries[i].count;
   return w;
}

float inv_armour(const Inventory *inv)
{
   float a = 0.0f;
   for (int i = 0; i < inv->count; i++)
      if (inv->entries[i].equipped && gItems.items[inv->entries[i].item].kind == ITEM_ARMOUR)
         a += gItems.items[inv->entries[i].item].power;
   return a;
}

void inv_toggle_equip(Inventory *inv, int e)
{
   if (e < 0 || e >= inv->count) return;
   InvEntry *en = &inv->entries[e];
   const Item *it = &gItems.items[en->item];
   if (it->kind == ITEM_WEAPON) {
      for (int i = 0; i < inv->count; i++)
         if (gItems.items[inv->entries[i].item].kind == ITEM_WEAPON) inv->entries[i].equipped = 0;
      if (inv->weapon == en->item) {
         inv->weapon = -1;
      } else {
         en->equipped = 1;
         inv->weapon = en->item;
      }
   } else if (it->kind == ITEM_ARMOUR) {
      if (en->equipped) {
         en->equipped = 0;
         return;
      }
      for (int i = 0; i < inv->count; i++) { // whatever shares a body slot comes off
         const Item *o = &gItems.items[inv->entries[i].item];
         if (o->kind == ITEM_ARMOUR && (o->slots & it->slots)) inv->entries[i].equipped = 0;
      }
      en->equipped = 1;
   }
}

float inv_weapon_damage(const Inventory *inv)
{
   if (inv->weapon < 0) return 4.0f; // fists
   return gItems.items[inv->weapon].power;
}

uint32_t inv_weapon_variant(const Inventory *inv)
{
   if (inv->weapon < 0) return 0;
   return gItems.items[inv->weapon].variant;
}

void inv_starting_kit(Inventory *inv)
{
   static const uint32_t kit[][2] = {{0x13989, 1}, {0x13952, 1}, {0x13953, 1}, {0x13951, 1}, {0x3EADD, 3},
                                     {0x3EAE0, 2}, {0x3EAE5, 1}, {0x64B3D, 2}};
   inv_clear(inv);
   inv->gold = 100;
   for (size_t k = 0; k < sizeof(kit) / sizeof(kit[0]); k++) {
      int item = item_by_form(kit[k][0]);
      if (item < 0) continue;
      inv_add(inv, item, kit[k][1]);
      int e = find_entry(inv, item);
      if (gItems.items[item].kind == ITEM_WEAPON || gItems.items[item].kind == ITEM_ARMOUR) inv_toggle_equip(inv, e);
   }
}

// ---------------------------------------------------------------------------------------

const char *shops_load(Shops *s, const char *sdRoot, const char *file)
{
   memset(s, 0, sizeof(*s));
   char path[256];
   snprintf(path, sizeof(path), "%s/wiiu/mudcrab/%s", sdRoot, file);
   uint32_t size = 0;
   uint8_t *d = read_file_progress(path, &size, NULL, 0, 0, NULL);
   if (!d) return NULL;
   const char *fail = NULL;
   if (size < 16 || memcmp(d, "MCWS", 4) != 0 || be32(d + 4) != 1) {
      fail = "A shops file is from an older packer: run wiiu-pack again";
      goto done;
   }
   s->count = be32(d + 8);
   s->listCount = be32(d + 12);
   if (16ull + s->count * 40ull + s->listCount * 4ull > size) {
      fail = "A shops file is truncated; copy it to the SD card again";
      goto done;
   }
   s->shops = calloc(s->count + 1, sizeof(Shop));
   s->list = calloc(s->listCount + 1, sizeof(uint32_t));
   s->stock = calloc(s->listCount + 1, sizeof(uint32_t));
   if (!s->shops || !s->list || !s->stock) {
      fail = "Out of memory for shops";
      goto done;
   }
   const uint8_t *p = d + 16;
   for (uint32_t i = 0; i < s->count; i++, p += 40) {
      Shop *sh = &s->shops[i];
      sh->flags = be32(p);
      sh->opens = p[4];
      sh->closes = p[5];
      sh->gold = be32(p + 8);
      sh->firstKeyword = be32(p + 12);
      sh->keywordCount = be32(p + 16);
      sh->firstStock = be32(p + 20);
      sh->stockCount = be32(p + 24);
      uint32_t w = be32(p + 32); // 28..31 unused
      sh->dropWeapon = w < gItems.count ? (int)w : -1;
      sh->dropGold = be32(p + 36);
      if (sh->firstKeyword + sh->keywordCount > s->listCount) sh->keywordCount = 0;
      if (sh->firstStock + sh->stockCount * 2 > s->listCount) sh->stockCount = 0;
   }
   for (uint32_t i = 0; i < s->listCount; i++, p += 4) s->stock[i] = s->list[i] = be32(p);
   s->loaded = 1;
done:
   free(d);
   if (fail) shops_free(s);
   return fail;
}

void shops_free(Shops *s)
{
   free(s->shops);
   free(s->list);
   free(s->stock);
   memset(s, 0, sizeof(*s));
}

int shop_sells(const Shops *s, int actor)
{
   return s->loaded && actor >= 0 && (uint32_t)actor < s->count && (s->shops[actor].flags & 1);
}

int shop_buys(const Shops *s, int actor, int item)
{
   if (!shop_sells(s, actor) || item < 0) return 0;
   const Shop *sh = &s->shops[actor];
   if (gItems.items[item].kind == ITEM_GOLD) return 0;
   int listed = 0;
   for (uint32_t k = 0; k < sh->keywordCount && !listed; k++) listed = item_has_keyword(item, s->list[sh->firstKeyword + k]);
   if (sh->keywordCount == 0) return 1; // buys anything
   return (sh->flags & 2) ? !listed : listed;
}

// Skyrim's prices for a new character: buying costs about three times the worth, selling
// brings in about a third.
uint32_t price_buy(int item)
{
   uint32_t v = gItems.items[item].value;
   uint32_t p = (uint32_t)ceilf((float)v * 2.6f);
   return p < 1 ? 1 : p;
}

uint32_t price_sell(int item)
{
   uint32_t v = gItems.items[item].value;
   uint32_t p = (uint32_t)floorf((float)v * 0.38f);
   return p < 1 && v > 0 ? 1 : p; // anything worth something fetches at least a coin
}

// ---------------------------------------------------------------------------------------
// Loot

uint32_t gLootTaken[LOOT_TAKEN_MAX];
uint32_t gLootTakenCount;

int loot_was_taken(uint32_t reference)
{
   for (uint32_t i = 0; i < gLootTakenCount; i++)
      if (gLootTaken[i] == reference) return 1;
   return 0;
}

void loot_mark_taken(uint32_t reference)
{
   if (!loot_was_taken(reference) && gLootTakenCount < LOOT_TAKEN_MAX) gLootTaken[gLootTakenCount++] = reference;
}

const char *loot_load(LootTable *l, const char *sdRoot, const char *file)
{
   memset(l, 0, sizeof(*l));
   char path[256];
   snprintf(path, sizeof(path), "%s/wiiu/mudcrab/%s", sdRoot, file);
   uint32_t size = 0;
   uint8_t *d = read_file_progress(path, &size, NULL, 0, 0, NULL);
   if (!d) return NULL; // an older pack: nothing to search
   const char *fail = NULL;
   uint32_t version = size >= 8 ? be32(d + 4) : 0;
   if (size < 12 || memcmp(d, "MCLT", 4) != 0 || version < 1 || version > 2) {
      fail = "A loot file is from an older packer: run wiiu-pack again";
      goto done;
   }
   uint32_t count = be32(d + 8);
   // First pass: how many item pairs.
   uint32_t words = 0;
   const uint8_t *p = d + 12, *end = d + size;
   for (uint32_t i = 0; i < count; i++) {
      if (p + 48 > end) { fail = "A loot file is truncated; copy it to the SD card again"; goto done; }
      uint32_t n = be32(p + 44);
      if (p + 48 + n * 8ull > end) { fail = "A loot file is truncated; copy it to the SD card again"; goto done; }
      words += n * 2;
      p += 48 + n * 8;
   }
   l->entries = calloc(count + 1, sizeof(LootEntry));
   l->items = calloc(words + 1, sizeof(uint32_t));
   if (!l->entries || !l->items) {
      free(l->entries);
      free(l->items);
      memset(l, 0, sizeof(*l));
      fail = "Out of memory for loot";
      goto done;
   }
   p = d + 12;
   for (uint32_t i = 0; i < count; i++) {
      LootEntry *e = &l->entries[i];
      e->reference = be32(p);
      e->container = be32(p + 4) == 0;
      e->web = be32(p + 4) == 2;
      e->gold = be32(p + 8);
      memcpy(e->name, p + 12, 31);
      e->name[31] = 0;
      e->itemCount = be32(p + 44);
      e->firstItem = l->itemWords;
      for (uint32_t k = 0; k < e->itemCount * 2; k++) {
         uint32_t v = be32(p + 48 + k * 4);
         if (k % 2 == 0 && v >= gItems.count) v = 0xFFFFFFFFu; // an item from another pack run
         l->items[l->itemWords++] = v;
      }
      e->instance = -1;
      e->taken = loot_was_taken(e->reference);
      p += 48 + e->itemCount * 8;
   }
   l->count = count;
   // Levers and pull chains.
   if (version >= 2 && p + 4 <= end) {
      uint32_t n = be32(p);
      const uint8_t *q = p + 4;
      uint32_t kids = 0;
      for (uint32_t i = 0; i < n && q + 8 <= end; i++) {
         uint32_t c = be32(q + 4);
         kids += c;
         q += 8 + c * 4;
      }
      if (q <= end) {
         l->levers = calloc(n + 1, sizeof(LootLever));
         l->children = calloc(kids + 1, sizeof(uint32_t));
         if (l->levers && l->children) {
            q = p + 4;
            for (uint32_t i = 0; i < n; i++) {
               LootLever *lv = &l->levers[i];
               lv->reference = be32(q);
               lv->childCount = be32(q + 4);
               lv->firstChild = l->childCount;
               for (uint32_t k = 0; k < lv->childCount; k++) l->children[l->childCount++] = be32(q + 8 + k * 4);
               lv->instance = -1;
               lv->pulled = loot_was_taken(lv->reference);
               q += 8 + lv->childCount * 4;
            }
            l->leverCount = n;
         }
      }
   }
   l->loaded = 1;
done:
   free(d);
   return fail;
}

void loot_free(LootTable *l)
{
   free(l->entries);
   free(l->items);
   free(l->levers);
   free(l->children);
   memset(l, 0, sizeof(*l));
}
