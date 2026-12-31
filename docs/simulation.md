# Simulating a level

**Simulate** plays the open level in the game itself, with its unsaved edits, and draws what is alive in it over the
level. `bigstar-sim` (`simulator/`) does the playing: melonDS's core, without a window, in a program of its own that the
host starts and stops. It uses melonDS's built-in replacement BIOS and firmware, so nothing but the ROM is needed.

How a level gets into the game: the ROM boots to its title screen once, and the machine's state there is kept. Loading a
level swaps in a ROM with every open level's bytes in it, restores that state, and asks the game for the level the way
its world map does. `stub.s` is the only code added to the game, in memory only.

**Pin to level** draws the game's screen in the level itself, where the game's camera is, instead of in the window. The
level scrolls along while the screen has the keyboard. A click elsewhere, or Esc, stops that, so the level can be edited
anywhere; a click on the game or **Go to the game** goes on. What is dragged or placed over the game shows through it.
When the area Mario is in is not the document showing, the screen is in the window until it is.

**Follow warps** brings the tab of the area Mario warps to forward, and opens it if it is closed. **Controls** sets the
key of each DS button, and **Sound** turns the game's sound on and off, with a
**Volume** under it while it is on. These are remembered on this machine.

## Editing while it plays

An edit goes into the running game about a tenth of a second later, and the game plays on: Mario, the actors, broken
blocks and taken coins stay as they are. A second machine takes a copy of the running one, has the game's own loader
read the area from the old ROM and from the new, and tries the differences out there first. Only then are they written
into the game being played.

- Tiles, zones, paths and entrances change where they lie. An entrance matters from the next time it is used.
- An added sprite's actor appears if it is in view, else when Mario gets there. A moved or changed one is made anew,
  and a deleted one's actor goes. Actors of sprites left alone carry on.
- Areas Mario is not in change when he next enters them.

What the game only reads while it loads makes it load again instead, in about a second and a half, with Mario put back
where he was with his power-up: area settings, backgrounds, views, tilesets and sprite sets, 256 sprites or more, and
any change that the copy did not survive. Actors, coins and the clock start over then.

## Limits

- USA ROMs (`A2DE`) only: every address in `simulator/main.cpp` is that version's.
- Worlds 1 to 8, the mushroom houses and the first five Mario vs. Luigi stages; not levels a module adds under a name of
  its own.
- A Mario vs. Luigi stage is played by Mario alone under the rules of a normal level: no Luigi, no Big Stars, no
  music and none of that mode's own counters. The game's own rules for it expect a second console to answer every frame.
- The desktop app only, and only for a host in the same process.
- An NCPatcher project plays its last build with the open levels laid over it, or the clean ROM if it was never built.
- No touch screen yet, and only the screen the level is on is shown.
- The packages in `packaging/` do not carry `bigstar-sim` yet, and it has only been built on macOS. Without it the Simulate
  button is not shown.

## Messages

Each is a tag byte, a little-endian `u32` length and that many bytes. Coordinates are the game's 20.12 fixed point.

| Tag | Sent by | Holds |
| --- | --- | --- |
| `L` | host | load number, world, level, area (from 0) and whether to go on with the running game (1) or start the level (0) as `u32`s, then the ROM |
| `K` | host | the held DS keys, `u32`. Without one for two seconds the game waits |
| `F` | program | load number, area (`0xffffffff` between areas), camera left, top, width and height, actor count; for each actor its number in the game, x, y, first x and y, then `u16`s: actor id, level sprite number (`0xffff` for none) and tile x and y; then the screen the level is on, 256×192 RGBA |
| `S` | program | load number, then what was heard in one frame: 48000 samples a second, left and right as `i16`s |
| `E` | program | load number, then why the level is not running, as text |
