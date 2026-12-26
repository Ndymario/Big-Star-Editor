# Simulating a level

**Simulate** plays the open level in the game itself, with its unsaved edits, and draws what is alive in it over the
level. `bigstar-sim` (`simulator/`) does the playing: melonDS's core, without a window, in a program of its own that the
host starts and stops. It uses melonDS's built-in replacement BIOS and firmware, so nothing but the ROM is needed.

How a level gets into the game: the ROM boots to its title screen once, and the machine's state there is kept. Loading a
level swaps in a ROM with every open level's bytes in it, restores that state, and asks the game for the level the way
its world map does. `stub.s` is the only code added to the game, in memory only.

## Limits

- USA ROMs (`A2DE`) only: every address in `simulator/main.cpp` is that version's.
- Worlds 1 to 8 and the mushroom houses; not Mario vs. Luigi levels, nor levels a module adds under a name of its own.
- The desktop app only, and only for a host in the same process.
- An NCPatcher project plays its last build with the open levels laid over it, or the clean ROM if it was never built.
- No sound, touch screen or bottom screen yet.
- The packages in `packaging/` do not carry `bigstar-sim` yet, and it has only been built on macOS.

## Messages

Each is a tag byte, a little-endian `u32` length and that many bytes. Coordinates are the game's 20.12 fixed point.

| Tag | Sent by | Holds |
| --- | --- | --- |
| `L` | host | load number, world, level and area (from 0) as `u32`s, then the ROM |
| `K` | host | the held DS keys, `u32`. Without one for two seconds the game waits |
| `F` | program | load number, area (`0xffffffff` between areas), camera left, top, width and height, actor count; for each actor its number in the game, x, y, first x and y, then `u16`s: actor id, level sprite number (`0xffff` for none) and tile x and y; then the top screen, 256×192 RGBA |
| `E` | program | load number, then why the level is not running, as text |
