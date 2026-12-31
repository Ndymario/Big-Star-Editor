// Runs one level of New Super Mario Bros. (USA) and reports what is alive in it.
//
// A message either way is a tag byte, a little-endian u32 length and that many bytes; docs/simulation.md lists them.
// The addresses are the USA ROM's. The host sends no other.
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <future>
#include <map>
#include <memory>
#include <mutex>
#include <optional>
#include <set>
#include <string>
#include <thread>
#include <vector>

#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif

#include "Args.h"
#include "NDS.h"
#include "Savestate.h"

using namespace melonDS;
using Clock = std::chrono::steady_clock;

namespace {

constexpr u32 LOOP_CALL = 0x02004ee4;         // the main loop's call that the stub stands in for
constexpr u32 LOOP_CALL_CODE = 0xeb0038ed;    // what the game has there
constexpr u32 STUB = 0x01ffffa0;              // the unused end of ITCM
constexpr u32 STUB_ITCM = 0x7fa0;
constexpr u32 MAILBOX = 0x027ff000;
constexpr u32 PROCESS_LIST = 0x0208fb18;      // first link of the list of running objects
constexpr u32 STAGE_READY = 0x02088bd4;
constexpr u32 CURRENT_AREA = 0x02085a94;      // counted through every area of every level
constexpr u32 CAMERA[4] = {0x020cae1c, 0x020cad94, 0x020cada4, 0x020cad8c}; // left, top, width, height
constexpr u32 PLAYER = 0x0208b35c;            // Mario
constexpr u32 PLAYER_POWER = 0x0208b324;
constexpr u32 PLAYER_ENTRANCE = 0x0208b0a0;   // the entrance Mario came by, 20 bytes
constexpr u32 ENTRANCE_KIND = 14;            // in an entrance: 0 for one Mario just stands at
constexpr u32 VIEW_CENTER = 0x020caeb8;

// The loaded area's file: how many bytes and entries each of its 14 blocks has, and where it is.
constexpr u32 BLOCK_SIZE = 0x0208b0f8, BLOCK_COUNT = 0x0208b130, BLOCK = 0x0208b168;
constexpr u32 BLOCKS = 14, ENTRANCES = 5, SPRITES = 6;
constexpr u32 ENTRY_BYTES[BLOCKS] = {32, 24, 20, 20, 20, 20, 12, 16, 12, 8, 8, 16, 16, 16};
// Sprites are sorted by view: where each view's start, how many it has and which number the first is.
constexpr u32 VIEW_SPRITES = 0x0208b1a0, VIEW_COUNT = 0x0208b220, VIEW_FIRST = 0x0208b2a0, VIEWS = 32;
constexpr u32 SPRITE_FLAGS = 0x020ca3cc;      // a byte each: 1 for one that has its actor, or had and is not to again
constexpr u32 SPRITE_TIMERS = 0x020ca64c;     // a u16 each
constexpr u32 SPRITE_LIMIT = 256;
constexpr u32 FLAG_POINTER = 0x3d8, TIMER_POINTER = 0x3cc; // in an actor, to its sprite's
constexpr u32 SPRITE_ACTORS = 0x020c22b8;     // the actor each sprite number makes
constexpr u32 SPRITE_NUMBERS = 326;
constexpr u32 ACTOR_RECORDS = 0x0208fb98;     // where the table of them is; the third word of one loads its actor's files
constexpr u32 LEVEL_FILES = 0x02085e0c;       // set while files are loaded for the level

constexpr u32 TILE_MAP = 0x020cad40;          // the object that draws the level's tiles
constexpr u32 TILE_PAGES = 0x020cafe0;        // 16x16 tiles each, 0 being the empty one
constexpr u32 PAGE_OF = 0x64, ZONE_OF = 0x264, NEXT_PAGE = 0x464, PAGE_LIMIT = 128;
constexpr u32 MAP_PAGES = 512;                // 32 across, 16 down

// The game's own functions.
constexpr u32 LOAD_LEVEL = 0x0200696c, LOAD_TILES = 0x020b035c, DRAW_TILES = 0x020aeb70;
constexpr u32 RELEASE_COURSE = 0x0201f60c, LOAD_COURSE = 0x0201f624;
constexpr u32 ALLOCATE = 0x0204c0c4, END_OBJECT = 0x0204d08c, MAKE_SPRITES = 0x0209aff8;
constexpr u32 VIEW_AT = 0x0201f000, VIEW_PALETTES = 0x020a16a8, RESET_CAMERA = 0x020bbbdc;
constexpr u32 END_OTHER_VIEWS = 0x02118e6c, ENTER_VIEW = 0x0209c2f8, REFRESH_CAMERA = 0x020ad06c;
constexpr u32 ENTRANCE_AT = 0x0201e1d4;

// Where the stub looks: its arguments, the function, the flag and the result.
constexpr u32 MAIL_FLAG = MAILBOX + 72, MAIL_RESULT = MAILBOX + 76;
constexpr u32 GO = 0, CALL = 1, HOLD = 2;
constexpr int CALL_FRAMES = 300;

constexpr u32 SCENE_STAGE = 3, SCENE_TITLE = 4, SCENE_INTRO = 13, SCENE_NONE = 0xffff;
constexpr u32 KEY_A = 1;
constexpr int LOAD_FRAMES = 1500, REHEARSAL_FRAMES = 10, FADE_FRAMES = 45;
constexpr std::chrono::nanoseconds FRAME{16714984}; // 59.8261 Hz

// stub.s, assembled.
const u32 stub[] = {
    0xe92d40f0, 0xe59f4050, 0xe5945048, 0xe3550001, 0x3a00000e, 0x1afffffb, 0xe24dd034, 0xe3a07030,
    0xe7945007, 0xe78d5007, 0xe2577004, 0x5afffffb, 0xe2846034, 0xe896100f, 0xe12fff3c, 0xe28dd034,
    0xe584004c, 0xe3a05002, 0xe5845048, 0xeaffffed, 0xe8bd40f0, 0xe51ff004, 0x020132a0, 0x027ff000,
};

struct Load {
    u32 number, world, stage, area, keep; // keep: the game goes on, with the level's changes in it
    std::unique_ptr<u8[]> rom;
    u32 romLength;
};

std::mutex inbox;
std::condition_variable arrived;
std::optional<Load> waiting;
u32 keys = 0;
Clock::time_point heard;

bool readAll(void *to, size_t size) { return fread(to, 1, size, stdin) == size; }

// The host closing its end, or breaking the framing, ends the program.
void listen() {
    for (;;) {
        u8 tag;
        u32 length;
        if (!readAll(&tag, 1) || !readAll(&length, 4)) break;
        if (tag == 'L' && length > 20) {
            Load load{};
            if (!readAll(&load.number, 4) || !readAll(&load.world, 4) || !readAll(&load.stage, 4) || !readAll(&load.area, 4) ||
                !readAll(&load.keep, 4)) break;
            load.romLength = length - 20;
            load.rom = std::make_unique<u8[]>(load.romLength);
            if (!readAll(load.rom.get(), load.romLength)) break;
            std::lock_guard lock(inbox);
            // One that was to replace the game still is, whatever came after it.
            if (waiting && !waiting->keep) load.keep = 0;
            waiting = std::move(load);
            heard = Clock::now();
        } else if (tag == 'K' && length == 4) {
            u32 mask;
            if (!readAll(&mask, 4)) break;
            std::lock_guard lock(inbox);
            keys = mask;
            heard = Clock::now();
        } else {
            break;
        }
        arrived.notify_one();
    }
    _Exit(0);
}

void send(char tag, const std::vector<u8> &payload) {
    u32 length = static_cast<u32>(payload.size());
    bool sent = fwrite(&tag, 1, 1, stdout) == 1 && fwrite(&length, 4, 1, stdout) == 1 &&
                fwrite(payload.data(), 1, payload.size(), stdout) == payload.size() && fflush(stdout) == 0;
    if (!sent) _Exit(0);
}

template <typename T> void put(std::vector<u8> &out, T value) {
    const u8 *bytes = reinterpret_cast<const u8 *>(&value);
    out.insert(out.end(), bytes, bytes + sizeof value);
}

struct Failure { std::string text; };

bool interrupted() {
    std::lock_guard lock(inbox);
    return waiting && !waiting->keep;
}

using Cart = std::unique_ptr<NDSCart::CartCommon>;
using State = std::unique_ptr<Savestate>;

// One DS with the game in it.
class Game {
public:
    std::unique_ptr<NDS> ds;

    explicit Game(Cart cart) {
        NDSArgs args;
        args.JIT = std::nullopt;
        ds = std::make_unique<NDS>(std::move(args), nullptr);
        ds->SetNDSCart(std::move(cart));
        ds->Reset();
        ds->SetupDirectBoot("nsmb.nds");
        ds->Start();
    }

    // Every address is inside main memory once masked, so a pointer the game left dangling reads as garbage, not a crash.
    template <typename T> T peek(u32 address) {
        T value;
        memcpy(&value, ds->MainRAM + (address & 0x3ffffc) + (address & 3), sizeof value);
        return value;
    }
    template <typename T> void poke(u32 address, T value) { memcpy(ds->MainRAM + (address & 0x3fffff), &value, sizeof value); }
    std::vector<u8> read(u32 address, u32 size) {
        address &= 0x3fffff;
        size = std::min(size, 0x400000 - address);
        return {ds->MainRAM + address, ds->MainRAM + address + size};
    }
    void write(u32 address, const std::vector<u8> &bytes) {
        address &= 0x3fffff;
        memcpy(ds->MainRAM + address, bytes.data(), std::min<size_t>(bytes.size(), 0x400000 - address));
    }
    static bool isPointer(u32 address) { return address >= 0x02000000 && address < 0x023fff00; }

    template <typename F> void eachObject(F visit) {
        u32 link = peek<u32>(PROCESS_LIST);
        for (int n = 0; isPointer(link) && n < 1000; n++, link = peek<u32>(link + 4)) {
            u32 object = peek<u32>(link + 8);
            if (isPointer(object)) visit(object, peek<u16>(object + 0x0c), peek<u8>(object + 0x12));
        }
    }

    u32 scene() {
        u32 found = SCENE_NONE;
        eachObject([&](u32, u16 id, u8 type) { if (type == 1 && found == SCENE_NONE) found = id; });
        return found;
    }
    bool playing() { return scene() == SCENE_STAGE && peek<u32>(STAGE_READY); }

    void run(u32 pressed) {
        ds->SetKeyMask(0xfff & ~pressed);
        ds->RunFrame();
    }

    State save() {
        auto state = std::make_unique<Savestate>();
        ds->DoSavestate(state.get());
        state->Finish();
        if (state->Error) throw Failure{"The emulator could not keep the game's state."};
        return state;
    }
    void restore(Savestate &state) {
        Savestate back(state.Buffer(), state.Length(), false);
        ds->DoSavestate(&back);
        if (back.Error) throw Failure{"The emulator could not go back to an earlier state."};
    }

    // Starts the ROM and plays to the title screen, where every level is loaded from.
    void boot() {
        int frame = 0;
        for (; frame < 3000 && scene() != SCENE_TITLE; frame++) run(frame > 240 && frame % 20 < 3 ? KEY_A : 0);
        if (scene() != SCENE_TITLE) throw Failure{"The game did not reach its title screen."};
        for (int i = 0; i < 60; i++) run(0);

        if (peek<u32>(LOOP_CALL) != LOOP_CALL_CODE) throw Failure{"This ROM's code patches change the main loop, so a level cannot be started in it."};
        for (u32 i = 0; i < sizeof stub; i++)
            if (ds->ARM9.ITCM[STUB_ITCM + i]) throw Failure{"This ROM's code patches use the memory the simulation needs."};
        poke<u32>(MAIL_FLAG, GO);
        memcpy(ds->ARM9.ITCM + STUB_ITCM, stub, sizeof stub);
        poke<u32>(LOOP_CALL, 0xeb000000 | (((STUB - (LOOP_CALL + 8)) >> 2) & 0xffffff));
        ds->ARM9.ICacheInvalidateAll();
        for (int i = 0; i < 5; i++) run(0);
    }

    // Stops the game between two turns of its main loop, where everything in it is at rest, until `go`.
    void hold() {
        call(VIEW_AT, {VIEW_CENTER}); // any call will do
    }
    void go() { poke<u32>(MAIL_FLAG, GO); }

    // Has the game run one of its functions, and answers with what it returned. The game then waits as `hold` leaves it.
    u32 call(u32 function, std::vector<u32> registers, const std::vector<u32> &stack = {}) {
        registers.resize(4);
        for (u32 i = 0; i < stack.size(); i++) poke<u32>(MAILBOX + 4 * i, stack[i]);
        for (u32 i = 0; i < 4; i++) poke<u32>(MAILBOX + 52 + 4 * i, registers[i]);
        poke<u32>(MAILBOX + 68, function);
        poke<u32>(MAIL_FLAG, CALL);
        for (int i = 0; peek<u32>(MAIL_FLAG) != HOLD; i++) {
            if (i == CALL_FRAMES) throw Failure{"The game stopped answering."};
            run(0);
        }
        return peek<u32>(MAIL_RESULT);
    }

    u32 allocate(u32 size) {
        u32 room = call(ALLOCATE, {size});
        if (!isPointer(room)) throw Failure{"The game has no memory left for this change."};
        return room;
    }

    // Loads an area from the title screen. False when another load came in meanwhile.
    // `standing` has Mario start on his feet however he would come in: out of a pipe, say.
    bool start(Savestate &title, u32 world, u32 stage, u32 area, u32 power, bool standing) {
        restore(title);
        call(LOAD_LEVEL, {SCENE_INTRO, 0, world, stage}, {area, 0, 1, 0, 1, power, 0xff, 1, 1, 0xff, 1, 0, 0xffffffff});
        go();
        int ready = 0;
        u32 entrance = 0;
        u8 kind = 0;
        for (int i = 0; ready < 5; i++) {
            if (i == LOAD_FRAMES) throw Failure{"The game did not start this level. It may have crashed while loading it."};
            if (interrupted()) return false;
            run(0);
            if (playing()) ready++;
            u32 first = peek<u32>(BLOCK + 4 * ENTRANCES);
            if (standing && !entrance && first && peek<u32>(PLAYER_ENTRANCE) == first) {
                entrance = first + ENTRANCE_KIND;
                kind = peek<u8>(entrance);
                poke<u8>(entrance, 0);
            }
        }
        if (entrance) poke<u8>(entrance, kind);
        return true;
    }
};

// An area as the game has it in memory once loaded.
struct Area {
    std::vector<u16> tiles; // 512 across, 256 down
    std::vector<u8> pages, zones;
    std::vector<u8> blocks[BLOCKS];
    u32 counts[BLOCKS];
    u32 viewCount[VIEWS], viewFirst[VIEWS];

    // The game has to be held.
    static Area of(Game &game) {
        Area area;
        u32 map = game.peek<u32>(TILE_MAP);
        area.pages = game.read(map + PAGE_OF, MAP_PAGES);
        area.zones = game.read(map + ZONE_OF, MAP_PAGES);
        area.tiles.resize(MAP_PAGES * 256);
        for (u32 at = 0; at < MAP_PAGES; at++) {
            u32 page = game.peek<u32>(TILE_PAGES + 4 * (area.pages[at] % PAGE_LIMIT));
            for (u32 i = 0; i < 256; i++) area.tiles[at * 256 + i] = game.peek<u16>(page + 2 * i);
        }
        for (u32 block = 0; block < BLOCKS; block++) {
            area.counts[block] = std::min(game.peek<u32>(BLOCK_COUNT + 4 * block), 4096u);
            area.blocks[block] = game.read(game.peek<u32>(BLOCK + 4 * block), area.counts[block] * ENTRY_BYTES[block]);
        }
        for (u32 view = 0; view < VIEWS; view++) {
            area.viewCount[view] = game.peek<u32>(VIEW_COUNT + 4 * view);
            area.viewFirst[view] = game.peek<u32>(VIEW_FIRST + 4 * view);
        }
        return area;
    }
};

struct Sprite { u16 number, x, y; };
Sprite spriteAt(const std::vector<u8> &block, u32 i) {
    Sprite sprite;
    memcpy(&sprite, &block[12 * i], sizeof sprite);
    return sprite;
}

// Where an object was first seen, and the level sprite it was made from, if it was.
struct Placed { s32 x, y; std::optional<u32> entry; Sprite sprite; };

// A change to the level, worked out beside the running game.
struct Change {
    u32 area = 0, power = 0; // where the game was, counted through every level, and what Mario was
    Area before, after;      // as the game loads it without and with the change
    bool fits = false;       // it can go into the running game; if not, the game beside it has loaded the level anew
    std::string failure;
};

// What is remembered about the actors of a game, and the changes to it that go by them.
struct Known {
    std::map<u32, Placed> placed; // by the object's own number, which the game never reuses
    std::set<u16> loaded;         // the actors whose files the area has loaded
    u32 loadedArea = 0;

    // Puts the differences into the running game, and nothing else: what happened in it since it loaded stays.
    void apply(Game &game, const Change &change, const NDSCart::CartCommon &from) {
        game.hold();
        // For the areas still to come. The cartridge object only gives its ROM out to be read, but it is ours.
        auto &to = *game.ds->NDSCartSlot.GetCart();
        if (&to != &from) memcpy(const_cast<u8 *>(to.GetROM()), from.GetROM(), to.GetROMLength());
        applyTiles(game, change);
        // Entrances, zones and paths.
        for (u32 block : {5, 8, 9, 10, 11, 12})
            if (change.before.blocks[block] != change.after.blocks[block]) applyBlock(game, block, change.after);
        if (change.before.blocks[SPRITES] != change.after.blocks[SPRITES]) applySprites(game, change.after);
        game.go();
    }

    void applyTiles(Game &game, const Change &change) {
        const Area &before = change.before, &after = change.after;
        u32 map = game.peek<u32>(TILE_MAP);
        bool drawn = false;
        for (u32 at = 0; at < MAP_PAGES; at++) {
            if (before.zones[at] != after.zones[at]) game.poke<u8>(map + ZONE_OF + at, after.zones[at]);
            for (u32 i = 256 * at; i < 256 * (at + 1); i++) {
                if (before.tiles[i] == after.tiles[i]) continue;
                drawn = true;
                u32 page = game.peek<u8>(map + PAGE_OF + at);
                if (!page) {
                    page = game.peek<u16>(map + NEXT_PAGE);
                    if (page >= PAGE_LIMIT) throw Failure{"This level has more tiles than the game has room for."};
                    u32 room = game.allocate(0x200);
                    game.write(room, game.read(game.peek<u32>(TILE_PAGES), 0x200));
                    game.poke<u32>(TILE_PAGES + 4 * page, room);
                    game.poke<u8>(map + PAGE_OF + at, page);
                    game.poke<u16>(map + NEXT_PAGE, page + 1);
                }
                game.poke<u16>(game.peek<u32>(TILE_PAGES + 4 * page) + 2 * (i % 256), after.tiles[i]);
            }
        }
        if (drawn) game.call(DRAW_TILES, {map, 0});
    }

    // Where it was if there is room, else somewhere new. The old one stays, since objects may point into it.
    void applyBlock(Game &game, u32 block, const Area &area) {
        u32 count = area.counts[block], size = count * ENTRY_BYTES[block];
        u32 at = game.peek<u32>(BLOCK + 4 * block);
        if (count > game.peek<u32>(BLOCK_COUNT + 4 * block)) {
            at = game.allocate(size + ENTRY_BYTES[block]);
            game.poke<u32>(BLOCK + 4 * block, at);
        }
        game.write(at, area.blocks[block]);
        if (block == SPRITES) game.poke<u16>(at + size, 0xffff); // ends the list, where it already did if it is full
        game.poke<u32>(BLOCK_COUNT + 4 * block, count);
        game.poke<u32>(BLOCK_SIZE + 4 * block, size);
    }

    void applySprites(Game &game, const Area &after) {
        std::vector<u8> old = Area::of(game).blocks[SPRITES];
        const std::vector<u8> &now = after.blocks[SPRITES];
        u32 oldCount = std::min<u32>(old.size() / 12, SPRITE_LIMIT), count = now.size() / 12;
        // A sprite that is as it was keeps its actor. A changed one is one gone and one new.
        std::vector<std::optional<u32>> to(oldCount);
        std::vector<bool> kept(count);
        for (u32 i = 0; i < oldCount; i++)
            for (u32 j = 0; j < count && !to[i]; j++)
                if (!kept[j] && !memcmp(&old[12 * i], &now[12 * j], 12)) to[i] = j, kept[j] = true;

        std::vector<u8> flags(SPRITE_LIMIT);
        std::vector<u16> timers(SPRITE_LIMIT);
        for (u32 i = 0; i < oldCount; i++) {
            if (!to[i]) continue;
            flags[*to[i]] = game.peek<u8>(SPRITE_FLAGS + i);
            timers[*to[i]] = game.peek<u16>(SPRITE_TIMERS + 2 * i);
        }
        std::vector<u32> gone;
        game.eachObject([&](u32 object, u16, u8 type) {
            if (type != 2) return;
            auto known = placed.find(game.peek<u32>(object + 4));
            std::optional<u32> i = pointsAt(game, object);
            bool points = i.has_value();
            if (!points && known != placed.end()) i = known->second.entry;
            if (!i || *i >= oldCount) return;
            if (points) {
                game.poke<u32>(object + FLAG_POINTER, to[*i] ? SPRITE_FLAGS + *to[*i] : 0);
                game.poke<u32>(object + TIMER_POINTER, to[*i] ? SPRITE_TIMERS + 2 * *to[*i] : 0);
            }
            if (known != placed.end()) known->second.entry = to[*i];
            if (!to[*i]) gone.push_back(object);
        });
        for (u32 object : gone) game.call(END_OBJECT, {object});

        applyBlock(game, SPRITES, after);
        u32 table = game.peek<u32>(BLOCK + 4 * SPRITES);
        for (u32 view = 0; view < VIEWS; view++) {
            game.poke<u32>(VIEW_SPRITES + 4 * view, table + 12 * after.viewFirst[view]);
            game.poke<u32>(VIEW_COUNT + 4 * view, after.viewCount[view]);
            game.poke<u32>(VIEW_FIRST + 4 * view, after.viewFirst[view]);
        }

        u32 current = game.peek<u32>(CURRENT_AREA);
        if (loadedArea != current) loaded.clear(), loadedArea = current;
        for (u32 i = 0; i < oldCount; i++) loaded.insert(actorOf(game, spriteAt(old, i).number));
        game.poke<u32>(LEVEL_FILES, 1);
        for (u32 j = 0; j < count; j++) {
            u16 actor = actorOf(game, spriteAt(now, j).number);
            u32 files = game.peek<u32>(game.peek<u32>(game.peek<u32>(ACTOR_RECORDS) + 4 * actor) + 8);
            if (loaded.insert(actor).second && files) game.call(files, {});
        }

        // The game makes an actor for each sprite in view that has none; only the new ones are to look like that.
        for (u32 i = 0; i < SPRITE_LIMIT; i++) {
            game.poke<u8>(SPRITE_FLAGS + i, i < count && !kept[i] ? 0 : 1);
            game.poke<u16>(SPRITE_TIMERS + 2 * i, timers[i]);
        }
        game.call(MAKE_SPRITES, {0, 0});
        for (u32 i = 0; i < SPRITE_LIMIT; i++)
            if (i >= count || kept[i]) game.poke<u8>(SPRITE_FLAGS + i, flags[i]);
    }

    u16 actorOf(Game &game, u16 sprite) { return sprite < SPRITE_NUMBERS ? game.peek<u16>(SPRITE_ACTORS + 2 * sprite) : 0; }

    // Most actors point at the flags of the sprite they were made from. The simplest do not, and may be too small to ask.
    std::optional<u32> pointsAt(Game &game, u32 object) {
        u32 i = game.peek<u32>(object + FLAG_POINTER) - SPRITE_FLAGS;
        if (i < SPRITE_LIMIT && game.peek<u32>(object + TIMER_POINTER) == SPRITE_TIMERS + 2 * i) return i;
        return std::nullopt;
    }

    // The level's own sprite an object was made from: the one it points at, or the nearest of its kind with its
    // settings. Asked once, on the frame the object appears, since it moves off from there.
    Placed origin(Game &game, u32 object, u16 id, u32 settings, s32 x, s32 y) {
        u32 table = game.peek<u32>(BLOCK + 4 * SPRITES), count = game.peek<u32>(BLOCK_COUNT + 4 * SPRITES);
        Placed best{x, y, std::nullopt, {0xffff, 0, 0}};
        std::optional<u32> pointed = pointsAt(game, object);
        long nearest = 64;
        if (!Game::isPointer(table) || count > 4096) return best;
        for (u32 i = 0; i < count; i++) {
            Sprite sprite{game.peek<u16>(table + 12 * i), game.peek<u16>(table + 12 * i + 2), game.peek<u16>(table + 12 * i + 4)};
            if (pointed == i) return {x, y, i, sprite};
            if (sprite.number >= SPRITE_NUMBERS || actorOf(game, sprite.number) != id) continue;
            if (game.peek<u32>(table + 12 * i + 8) != settings) continue;
            long distance = std::max(std::labs(sprite.x * 16L - (x >> 12)), std::labs(sprite.y * 16L + (y >> 12)));
            if (distance >= nearest) continue;
            bool taken = false;
            for (auto &[guid, other] : placed) taken |= other.entry == i;
            if (!taken) nearest = distance, best.entry = i, best.sprite = sprite;
        }
        return best;
    }
};

class Simulation {
public:
    // Every load goes back to the title screen of the first one: the host starts another program for another game.
    void load(Load &load) {
        if (working.valid()) working.wait(), working = {};
        next.reset();
        Cart cart = parse(load);
        if (game) game->ds->SetNDSCart(std::move(cart));
        else game = std::make_unique<Game>(std::move(cart));
        if (!title) game->boot(), title = game->save();
        number = load.number, world = load.world, stage = load.stage, area = load.area;
        start();
    }

    // The same level with changes. The game plays on, and has them a moment later.
    void change(Load load) {
        number = load.number;
        next = std::move(load);
    }

    // One frame, unless a level is still loading: then as many as that takes, or until another load arrives.
    // What sounded while the game was changed or loaded, faster than it plays, is not heard.
    void step(u32 pressed) {
        if (working.valid() && working.wait_for(std::chrono::seconds(0)) == std::future_status::ready) finish(working.get());
        game->ds->SPU.DrainOutput();
        game->run(pressed);
        sound();
        u32 now = game->scene();
        // Dying or finishing leaves for the world map; back to the start instead.
        away = now == SCENE_STAGE || now == SCENE_INTRO || now == SCENE_NONE ? 0 : away + 1;
        if (away > 5) start();
        if (next && !working.valid() && game->playing()) {
            working = std::async(std::launch::async, [this, load = std::move(*next), state = game->save(), first = firstArea, copy = known]() mutable {
                return prepare(std::move(load), *state, first, std::move(copy));
            });
            next.reset();
        }
        report();
    }

private:
    std::unique_ptr<Game> game, beside; // the one that is seen, and the one changes are worked out in
    State title;
    std::optional<Load> next;
    std::future<Change> working;
    u32 number = 0, world = 0, stage = 0, area = 0, firstArea = 0;
    int away = 0;
    Known known;

    static Cart parse(Load &load) {
        auto cart = NDSCart::ParseROM(std::move(load.rom), load.romLength);
        if (!cart) throw Failure{"The emulator cannot read this ROM."};
        return cart;
    }

    void start() {
        known = {};
        away = 0;
        if (game->start(*title, world, stage, area, 0, false)) firstArea = game->peek<u32>(CURRENT_AREA) - area;
    }

    // Runs beside the game, in a copy of it: the game's own loader says what its tiles and sprites are to be.
    Change prepare(Load load, Savestate &state, u32 first, Known known) {
        Change change;
        try {
            const u8 *old = game->ds->NDSCartSlot.GetCart()->GetROM();
            u32 length = game->ds->NDSCartSlot.GetCart()->GetROMLength();
            Cart was = NDSCart::ParseROM(old, length, nullptr, std::nullopt), is = parse(load);
            if (!beside) beside = std::make_unique<Game>(std::move(was));
            else beside->ds->SetNDSCart(std::move(was));
            bool sameLength = is->GetROMLength() == length;
            try {
                beside->restore(state);
                beside->hold();
                change.area = beside->peek<u32>(CURRENT_AREA);
                change.power = beside->peek<u8>(PLAYER_POWER);
                beside->call(LOAD_TILES, {beside->peek<u32>(TILE_MAP)});
                change.before = Area::of(*beside);
                beside->ds->SetNDSCart(std::move(is));
                beside->restore(state);
                beside->hold();
                beside->call(LOAD_TILES, {beside->peek<u32>(TILE_MAP)});
                beside->call(RELEASE_COURSE, {change.area});
                beside->call(LOAD_COURSE, {change.area, 1});
                change.after = Area::of(*beside);
                if (sameLength && canChange(change.before, change.after)) {
                    // A rehearsal: whatever goes wrong with this change goes wrong in the copy.
                    beside->restore(state);
                    known.apply(*beside, change, *beside->ds->NDSCartSlot.GetCart());
                    for (int i = 0; i < REHEARSAL_FRAMES; i++) beside->run(0);
                    beside->hold();
                    change.fits = beside->playing();
                }
            } catch (const Failure &) {
                if (is) beside->ds->SetNDSCart(std::move(is));
            }
            if (!change.fits) {
                u32 power = change.power;
                beside->start(*title, world, stage, change.area - first, power, true);
                for (int i = 0; i < FADE_FRAMES; i++) beside->run(0);
            }
        } catch (const Failure &failure) {
            change.failure = failure.text;
        }
        return change;
    }

    // The settings, backgrounds, views and object banks are read once, when an area loads.
    static bool canChange(const Area &before, const Area &after) {
        for (u32 block : {0, 1, 2, 3, 4, 7, 13})
            if (before.blocks[block] != after.blocks[block]) return false;
        return after.counts[SPRITES] < SPRITE_LIMIT;
    }

    void finish(Change change) {
        if (!change.failure.empty()) throw Failure{change.failure};
        if (!game->playing() || game->peek<u32>(CURRENT_AREA) != change.area) {
            // Mario left for another area meanwhile: work the change out again for that one.
            if (next) return;
            auto &cart = *beside->ds->NDSCartSlot.GetCart();
            Load again{number, world, stage, area, 1, std::make_unique<u8[]>(cart.GetROMLength()), cart.GetROMLength()};
            memcpy(again.rom.get(), cart.GetROM(), again.romLength);
            next = std::move(again);
        } else if (change.fits) {
            known.apply(*game, change, *beside->ds->NDSCartSlot.GetCart());
        } else {
            takeOver();
        }
    }

    // Goes on in the game that has just loaded the level anew, with Mario where he is in this one.
    void takeOver() {
        u32 mario = game->peek<u32>(PLAYER);
        s32 x = game->peek<s32>(mario + 0x60), y = game->peek<s32>(mario + 0x64);
        std::swap(game, beside);
        known = {};
        // As the game does it when a pipe leads to somewhere in the same area.
        game->hold();
        u32 before = game->peek<u32>(PLAYER_ENTRANCE);
        game->call(ENTRANCE_AT, {static_cast<u32>(x), static_cast<u32>(y), 0, 1}, {0, 0xff});
        u8 view = game->peek<u8>(game->peek<u32>(PLAYER_ENTRANCE) + 0x12);
        if (view == 0xff) {
            game->poke<u32>(PLAYER_ENTRANCE, before); // no view there any more
        } else {
            u32 map = game->peek<u32>(TILE_MAP);
            mario = game->peek<u32>(PLAYER);
            for (u32 at : {mario + 0x60, VIEW_CENTER + 4}) game->poke<s32>(at, x), game->poke<s32>(at + 4, y);
            game->poke<u8>(mario + 0x2be, view);
            game->call(VIEW_PALETTES, {view});
            game->call(END_OTHER_VIEWS, {});
            game->call(RESET_CAMERA, {map, VIEW_CENTER, 0, 0});
            game->call(ENTER_VIEW, {0});
            game->call(REFRESH_CAMERA, {map});
        }
        game->go();
    }

    void sound() {
        int count = game->ds->SPU.GetOutputSize();
        std::vector<s16> samples(2 * count);
        count = game->ds->SPU.ReadOutput(samples.data(), count);
        std::vector<u8> out;
        put<u32>(out, number);
        const u8 *bytes = reinterpret_cast<const u8 *>(samples.data());
        out.insert(out.end(), bytes, bytes + 4 * count);
        send('S', out);
    }

    void report() {
        bool playing = game->scene() == SCENE_STAGE && game->peek<u32>(STAGE_READY);
        std::vector<u8> out;
        out.reserve(210000);
        put<u32>(out, number);
        put<u32>(out, playing ? game->peek<u32>(CURRENT_AREA) - firstArea : 0xffffffff);
        for (u32 edge : CAMERA) put<s32>(out, game->peek<s32>(edge));

        std::vector<u8> actors;
        u32 count = 0;
        std::map<u32, Placed> alive;
        if (playing) game->eachObject([&](u32 object, u16 id, u8 type) {
            if (type != 2) return;
            u32 guid = game->peek<u32>(object + 4);
            s32 x = game->peek<s32>(object + 0x60), y = game->peek<s32>(object + 0x64);
            auto seen = known.placed.find(guid);
            if (seen == known.placed.end()) seen = known.placed.emplace(guid, known.origin(*game, object, id, game->peek<u32>(object + 8), x, y)).first;
            alive.insert(*seen);
            const Placed &from = seen->second;
            put<u32>(actors, guid);
            put<s32>(actors, x);
            put<s32>(actors, y);
            put<s32>(actors, from.x);
            put<s32>(actors, from.y);
            put<u16>(actors, id);
            put<u16>(actors, from.sprite.number);
            put<u16>(actors, from.sprite.x);
            put<u16>(actors, from.sprite.y);
            count++;
        });
        known.placed = std::move(alive);
        put<u32>(out, count);
        out.insert(out.end(), actors.begin(), actors.end());

        // Some areas are played on the lower screen.
        int lower = game->ds->PowerControl9 >> 15 ? 0 : 1;
        const u32 *screen = game->ds->GPU.Framebuffer[game->ds->GPU.FrontBuffer][lower].get();
        for (int i = 0; i < 256 * 192; i++) {
            u32 bgra = screen[i];
            put<u32>(out, 0xff000000 | (bgra & 0xff) << 16 | (bgra & 0xff00) | (bgra >> 16 & 0xff));
        }
        send('F', out);
    }
};

} // namespace

int main() {
#ifdef _WIN32
    _setmode(_fileno(stdin), _O_BINARY);
    _setmode(_fileno(stdout), _O_BINARY);
#endif
    std::thread(listen).detach();
    Simulation simulation;
    bool running = false;
    u32 number = 0;
    auto next = Clock::now();
    for (;;) {
        std::optional<Load> load;
        u32 pressed;
        {
            std::unique_lock lock(inbox);
            // Nobody has asked for a frame in a while, so nobody is looking: wait rather than play on unseen.
            arrived.wait(lock, [&] { return waiting || (running && Clock::now() - heard < std::chrono::seconds(2)); });
            load.swap(waiting);
            pressed = keys;
        }
        try {
            if (load) {
                number = load->number;
                running = running && load->keep;
                if (running) simulation.change(std::move(*load));
                else simulation.load(*load);
                running = true;
            }
            simulation.step(pressed);
        } catch (const Failure &failure) {
            running = false;
            std::vector<u8> out;
            put<u32>(out, number);
            out.insert(out.end(), failure.text.begin(), failure.text.end());
            send('E', out);
        }
        next = std::max(next + FRAME, Clock::now() - FRAME);
        std::this_thread::sleep_until(next);
    }
}
