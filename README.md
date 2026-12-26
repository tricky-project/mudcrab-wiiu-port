# Mudcrab Wii U Port

An unofficial homebrew port of Skyrim that runs natively on the Wii U through Aroma.

**This is an early build.** Expect bugs. Regular updates are planned.

**No game files are included.** You need your own PC copy of Skyrim Special Edition or Anniversary Edition. The Windows installer converts your copy and puts it on your SD card.

## Download

Get `MudcrabWiiUPortSetup.exe` from the [latest release](../../releases/latest).

## What you'll need

- A Wii U with Aroma installed
- A 32GB FAT32 SD card
- A Windows PC with about 70GB free
- Your own copy of Skyrim Special Edition or Anniversary Edition (Steam or GOG)

## Installing

1. **Back up your SD card.**
2. Put the SD card in your PC and run `MudcrabWiiUPortSetup.exe`.
3. Follow the steps. The installer finds your game, checks your SD card, builds the Wii U files and copies them over.
4. Put the card back in your Wii U and open **Mudcrab Wii U Port** from the Wii U Menu.

The first conversion takes several hours. You can pause it and resume later.

Solstheim is optional. It's off by default and adds about 8GB.

## What's working

- The full Skyrim map, streamed in as you walk, with no loading screens in the open world
- All the walled cities and around 650 interiors
- The opening quest, from the cart ride through Helgen to Riverwood, plus Bleak Falls Barrow
- First and third person
- NPCs with schedules, voiced dialogue and shops
- Melee combat, blocking, the Flames spell, hostile wildlife and looting
- GamePad map with fast travel, journal, inventory and saving
- Day/night cycle, music and sound effects

## Performance

60fps is achievable in some regions with the graphics settings turned down. Busy towns and some interiors still drop well below that. The graphics options are on the main menu.

## Controls

These follow the Switch version of Skyrim.

| Button | Action |
| --- | --- |
| Left stick | Move (click to sneak) |
| Right stick | Look (click to switch first/third person) |
| A | Activate |
| B | Inventory |
| X | Jump |
| Y | Draw or sheathe weapon |
| ZR | Attack (hold for a power attack) |
| ZL | Block, or cast Flames if it's in your left hand |
| L (hold) | Sprint |
| R | Shout (not in the game yet) |
| + | Pause menu, including saving |
| - | Wait |
| D-pad up | Switch left hand between empty and Flames |
| D-pad down, left, right | Potions |

## Known issues

- Only the opening of the main quest is fully scripted, with more quests to come
- Shouts aren't in yet
- In third person, your character always wears the prisoner rags and doesn't show a weapon
- Some buildings and props glitch at a distance

## Reporting a bug

Open an [issue](../../issues), or message [u/tricky_project](https://www.reddit.com/user/tricky_project) on Reddit. Please include:

- What happened, and where you were in the game
- The zip from the installer's bug report button (it never includes game files or saves)

## Credits

Built on [Mudcrab](https://github.com/Mudcrab-Team/mudcrab) by the Mudcrab Team, an open-source project licensed under GPL-3.0.

## Licence

GPL-3.0. See [LICENSE](LICENSE).

## Disclaimer

This is a free, non-commercial fan project. It is not affiliated with or endorsed by Bethesda, ZeniMax or Nintendo. Skyrim and The Elder Scrolls are trademarks of their respective owners.
