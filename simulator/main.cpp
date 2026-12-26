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
#include <map>
#include <memory>
#include <mutex>
#include <optional>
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
constexpr u32 SPRITE_COUNT = 0x0208b130;      // the loaded area's block sizes, and its blocks
constexpr u32 SPRITE_TABLE = 0x0208b168;
constexpr u32 SPRITE_BLOCK = 6;
constexpr u32 SPRITE_ACTORS = 0x020c22b8;     // the actor each sprite number makes
constexpr u32 SPRITE_NUMBERS = 326;

constexpr u32 SCENE_STAGE = 3, SCENE_TITLE = 4, SCENE_INTRO = 13, SCENE_NONE = 0xffff;
constexpr u32 KEY_A = 1;
constexpr int LOAD_FRAMES = 1500;
constexpr std::chrono::nanoseconds FRAME{16714984}; // 59.8261 Hz

// stub.s, assembled.
const u32 stub[] = {
    0xe92d4ff0, 0xe59f4044, 0xe5945000, 0xe3550000, 0x0a00000a, 0xe3a05000, 0xe4845004,
    0xe24dd034, 0xe8b40fe0, 0xe88d0fe0, 0xe8b407e0, 0xe28db01c, 0xe88b07e0, 0xe894000f,
    0xeb001a63, 0xe28dd034, 0xe8bd4ff0, 0xe59fc000, 0xe12fff1c, 0x020132a0, 0x027ff000,
};

struct Load {
    u32 number, world, stage, area;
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
        if (tag == 'L' && length > 16) {
            Load load{};
            if (!readAll(&load.number, 4) || !readAll(&load.world, 4) || !readAll(&load.stage, 4) || !readAll(&load.area, 4)) break;
            load.romLength = length - 16;
            load.rom = std::make_unique<u8[]>(load.romLength);
            if (!readAll(load.rom.get(), load.romLength)) break;
            std::lock_guard lock(inbox);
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

std::unique_ptr<NDS> ds;

// Every address is inside main memory once masked, so a pointer the game left dangling reads as garbage, not a crash.
template <typename T> T peek(u32 address) {
    T value;
    memcpy(&value, ds->MainRAM + (address & 0x3ffffc) + (address & 3), sizeof value);
    return value;
}
template <typename T> void poke(u32 address, T value) { memcpy(ds->MainRAM + (address & 0x3fffff), &value, sizeof value); }
bool isPointer(u32 address) { return address >= 0x02000000 && address < 0x023fff00; }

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

void run(u32 pressed) {
    ds->SetKeyMask(0xfff & ~pressed);
    ds->RunFrame();
}

struct Failure { std::string text; };

// Starts the ROM and plays to the title screen, where every level is loaded from; returns the machine as it is there.
std::unique_ptr<Savestate> boot() {
    ds->Reset();
    ds->SetupDirectBoot("nsmb.nds");
    ds->Start();
    int frame = 0;
    for (; frame < 3000 && scene() != SCENE_TITLE; frame++) run(frame > 240 && frame % 20 < 3 ? KEY_A : 0);
    if (scene() != SCENE_TITLE) throw Failure{"The game did not reach its title screen."};
    for (int i = 0; i < 60; i++) run(0);

    if (peek<u32>(LOOP_CALL) != LOOP_CALL_CODE) throw Failure{"This ROM's code patches change the main loop, so a level cannot be started in it."};
    for (u32 i = 0; i < 96; i++)
        if (ds->ARM9.ITCM[STUB_ITCM + i]) throw Failure{"This ROM's code patches use the memory the simulation needs."};
    memcpy(ds->ARM9.ITCM + STUB_ITCM, stub, sizeof stub);
    poke<u32>(LOOP_CALL, 0xeb000000 | (((STUB - (LOOP_CALL + 8)) >> 2) & 0xffffff));
    ds->ARM9.ICacheInvalidateAll();
    for (int i = 0; i < 5; i++) run(0);

    auto state = std::make_unique<Savestate>();
    ds->DoSavestate(state.get());
    state->Finish();
    if (state->Error) throw Failure{"The emulator could not keep the title screen's state."};
    return state;
}

struct Sprite { u16 number, x, y; };
// Where an object was first seen, and the level sprite it was made from, if it was.
struct Placed { s32 x, y; std::optional<u32> entry; Sprite sprite; };

class Simulation {
public:
    // Every load goes back to the title screen of the first one: the host starts another program for another game.
    void load(Load &load) {
        auto cart = NDSCart::ParseROM(std::move(load.rom), load.romLength);
        if (!cart) throw Failure{"The emulator cannot read this ROM."};
        if (!ds) {
            NDSArgs args;
            args.JIT = std::nullopt;
            ds = std::make_unique<NDS>(std::move(args), nullptr);
        }
        ds->SetNDSCart(std::move(cart));
        if (!title) title = boot();
        number = load.number, world = load.world, stage = load.stage, area = load.area;
        start();
    }

    // One frame, unless a level is still loading: then as many as that takes, or until another load arrives.
    void step(u32 pressed) {
        run(pressed);
        u32 now = scene();
        // Dying or finishing leaves for the world map; back to the start instead.
        away = now == SCENE_STAGE || now == SCENE_INTRO || now == SCENE_NONE ? 0 : away + 1;
        if (away > 5) start();
        report();
    }

private:
    std::unique_ptr<Savestate> title;
    u32 number = 0, world = 0, stage = 0, area = 0, firstArea = 0;
    int away = 0;
    std::map<u32, Placed> placed; // by the object's own number, which the game never reuses

    void start() {
        Savestate back(title->Buffer(), title->Length(), false);
        ds->DoSavestate(&back);
        if (back.Error) throw Failure{"The emulator could not go back to the title screen."};
        placed.clear();
        away = 0;
        const u32 mail[] = {1, area, 0, 1, 0, 1, 0, 0xff, 1, 1, 0xff, 1, 0, 0xffffffff, SCENE_INTRO, 0, world, stage};
        for (u32 i = 0; i < std::size(mail); i++) poke<u32>(MAILBOX + 4 * i, mail[i]);
        int ready = 0;
        for (int i = 0; ready < 5; i++) {
            if (i == LOAD_FRAMES) throw Failure{"The game did not start this level. It may have crashed while loading it."};
            { std::lock_guard lock(inbox); if (waiting) return; }
            run(0);
            if (scene() == SCENE_STAGE && peek<u32>(STAGE_READY)) ready++;
        }
        firstArea = peek<u32>(CURRENT_AREA) - area;
    }

    // The level's own sprite an object was made from: the nearest of its kind with its settings. Asked once, on the
    // frame the object appears, since it moves off from there.
    Placed origin(u16 id, u32 settings, s32 x, s32 y) {
        u32 table = peek<u32>(SPRITE_TABLE + 4 * SPRITE_BLOCK), count = peek<u32>(SPRITE_COUNT + 4 * SPRITE_BLOCK);
        Placed best{x, y, std::nullopt, {0xffff, 0, 0}};
        long nearest = 64;
        if (!isPointer(table) || count > 4096) return best;
        for (u32 i = 0; i < count; i++) {
            Sprite sprite{peek<u16>(table + 12 * i), peek<u16>(table + 12 * i + 2), peek<u16>(table + 12 * i + 4)};
            if (sprite.number >= SPRITE_NUMBERS || peek<u16>(SPRITE_ACTORS + 2 * sprite.number) != id) continue;
            if (peek<u32>(table + 12 * i + 8) != settings) continue;
            long distance = std::max(std::labs(sprite.x * 16L - (x >> 12)), std::labs(sprite.y * 16L + (y >> 12)));
            if (distance >= nearest) continue;
            bool taken = false;
            for (auto &[guid, other] : placed) taken |= other.entry == i;
            if (!taken) nearest = distance, best.entry = i, best.sprite = sprite;
        }
        return best;
    }

    void report() {
        bool playing = scene() == SCENE_STAGE && peek<u32>(STAGE_READY);
        std::vector<u8> out;
        out.reserve(210000);
        put<u32>(out, number);
        put<u32>(out, playing ? peek<u32>(CURRENT_AREA) - firstArea : 0xffffffff);
        for (u32 edge : CAMERA) put<s32>(out, peek<s32>(edge));

        std::vector<u8> actors;
        u32 count = 0;
        std::map<u32, Placed> alive;
        if (playing) eachObject([&](u32 object, u16 id, u8 type) {
            if (type != 2) return;
            u32 guid = peek<u32>(object + 4);
            s32 x = peek<s32>(object + 0x60), y = peek<s32>(object + 0x64);
            auto known = placed.find(guid);
            if (known == placed.end()) known = placed.emplace(guid, origin(id, peek<u32>(object + 8), x, y)).first;
            alive.insert(*known);
            const Placed &from = known->second;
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
        placed = std::move(alive);
        put<u32>(out, count);
        out.insert(out.end(), actors.begin(), actors.end());

        const u32 *screen = ds->GPU.Framebuffer[ds->GPU.FrontBuffer][0].get();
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
                running = false;
                simulation.load(*load);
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
