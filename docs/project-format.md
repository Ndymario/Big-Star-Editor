# Projects

A Big Star project is an NCPatcher project: a directory with an `ncpatcher.yaml` (or `.yml`). The workspace lists every
such directory, named after the directory, and opening one is opening that directory. A legacy `ncpatcher.json` project
is listed too, so the editor can offer to migrate it. Big Star writes no project file of its own; the
`big-star-project.yaml` manifest earlier versions wrote is no longer read, and can be deleted.

## The clean ROM

`ncpatcher.yaml` need name no input ROM: where a clean ROM lies is different on every machine, and the configuration is
the same on all of them. NCPatcher takes it on the command line instead, with `--rom`, and accepts a `rom:` section
without `file` or `dir` when it is given:

```yaml
rom:
  output: build/nds/rom.nds
  backup: backup
```

The editor keeps the path in the project's `.bigstar/workspace.json`, beside the other per-project choices (variant,
module, autosave interval, backups kept), relative to the project when the ROM is inside it and as it is otherwise:

```json
{
  "active_variant": "en",
  "clean_rom": "rom.nds"
}
```

A project whose settings name no clean ROM, but whose `ncpatcher.yaml` does name one with `rom.file` that is there,
takes that one: it is written to `.bigstar/workspace.json` as if it had been chosen.

A project that opens without a usable clean ROM -- none set, the file gone, or a ROM that is not New Super Mario Bros.
-- still opens, says why in the project settings, and the frontend asks for one (`SetCleanRom`). **Build > Clean
ROM…** changes it later. A build is refused until there is one. On a served host it is chosen with a browser of the
workspace and must lie under it; the desktop app's own host takes a ROM anywhere on the machine by its full path, and
asks for it with the system's file dialog.

## The ROM the editor reads

There is no ROM path to configure. A build writes the active variant to the `rom.output` `ncpatcher.yaml` sets, with
`_<variant>` before the extension as NCPatcher names a variant's output (`build/nds/rom_en.nds`), and that is what the
editor reads, as `config dump --json` reports it. Before the variant's first build it reads the clean ROM. A project
with no `rom.output` cannot be built from the editor: NCPatcher would patch the clean ROM in place.

## The ROM is not unpacked

The editor reads the `.nds` where it lies. Nothing walks it into a directory of loose files first: opening a project opens the ROM, and a file's bytes are read from it on demand, through the FAT for an ordinary file and through the container for an archive member. What the editor shows is that read, overridden by a module source whenever the plan says a build would put one there — so an edit is visible before the build that applies it.

File IDs come from the ROM's own table and from NCPatcher's `files-dump` manifest (`RomFileEntry.id`), which is also the only source of provenance, and is what the Filesystem dock shows. None of it is mirrored into a file of the editor's own.

## Module edit targets

The ROM is a build result. Editor writes therefore go to an enabled module's `nitrofs` tree, never into the ROM itself. The active module and project variant are workspace choices; an existing module-supplied file keeps its supplying module while using the active variant layer, and an otherwise vanilla file uses the active module. A member of a Nitro archive is addressed as `a/b.narc!c/d` and written to `<module>/nitrofs/<layer>/b_narc/c/d`, which the next build sweeps back into the container. The Filesystem dock shows a member's file ID beside a loose file's: an archive carries the ROM's name-table structure and numbers its members the same way, so the number is a file ID in the container's table rather than the ROM's, and the footer names which container it belongs to.

Until NCPatcher rebuilds the ROM, these writes appear as **Pending**, with the file ID the next build would assign shown as a prediction. A successful build replaces the variant's output and reloads the generated module and file documents.

The Filesystem dock resolves project-level and selected-variant `files:` entries from NCPatcher's current config before module-tree offers. If NCPatcher is unavailable, it falls back to explicit-file provenance from the last manifest and does not invent prospective file IDs.

## World maps

The world maps are tables in overlay 8, not files. A project saves them as `bigstar_world_maps.s`, a source file the
editor rewrites whole: by default in the active module, as `ncp_over` patches that change the game's own tables where
they are, so no list changes length.

**Turn on the world map module** in the World Maps editor makes `modules/bigstar-world-maps` and adds it to
`modules: enabled:` in `ncpatcher.yaml`, the one line the editor ever writes there. With it the file holds the tables
whole, as data the build places in the ARM9 binary (about 11 KB for the eight worlds), and patches only the game's
table of worlds to point at them. No game code changes. Nodes, paths, exits, signs, buildings and route steps can then
be added and removed, up to what the game has room for while it runs and in its save file: 25 nodes, 30 paths, 5 signs,
4 towers and castles, 8 Toad houses and 5 cutscene routes a world. A patch file an earlier save left in another module is taken
over and removed, so only one file patches the maps. To turn the module off, take its line out of `ncpatcher.yaml`; the
game then reads its own tables again.

A new path's walk is added to the world's `move` file as a straight line, to be reshaped in Blender. The game keeps a
path closed until a node's list of paths to reveal names it.

### The lower screen's map

The lower screen marks where the player and the two wandering enemies are on a picture of the world. Where each node
is marked is a list of pixel positions in overlay 8, one list a world and a second for the last world's later picture.
A node's panel shows its mark as **Lower screen**; **From position** sets it by where the node stands, going by the
nearest marked node, which is also what an added node starts with. Without the module the lists are changed where
they are; with it they are written anew at their new lengths, and the game's table of them pointed at the new ones.

The picture itself, with its dots and lines and the tiles that show a path once it opens, is files of the ROM and
tables the editor does not write: an added node has a mark but no dot.

### Maps made with Goombatlas

Goombatlas, the older world map tool, exports a world as C source that a code patch compiles into the game, and
points that world's record in overlay 8 at the compiled lists: every list but the cutscene routes, which stay the
original game's. In a ROM built that way the lists are in the ARM9 binary: in a block it loads after the overlays, or
in room made inside the program itself. The editor lays the program, its blocks and the overlay out as the game has
them in memory, reads the lists from there and shows the maps, for looking at only: nothing can be saved into such a
ROM, since the lists are compiled code's data. A compressed ARM9, or a table that points anywhere else, is not read:
the editor then says the maps were moved out of the overlay.

The table of such a ROM may still hold the original game's counts, so the lengths of a world whose lists were moved
are told from the lists. The nodes are the records that start with a pointer to a list of exits that ends, up to
where another list starts. Nothing ends the list of paths. Where the next list of any world starts within sixty paths
after it and all between reads as paths (a path's last byte is zero), it reaches to there: that is how a compiler lays
the export out. Otherwise it holds the paths the nodes' exits name and those after them that read as paths and are not
all zero. So for a ROM laid out in a way not seen yet, paths that nothing names can be missed, or memory that reads as
a path taken for one; exits and nodes are not at risk in the same way.

To edit such maps, bring them into an NCPatcher project whose world map module is on: **Import from a ROM…**, in
the world panel's Lists section, reads another ROM's eight worlds (Goombatlas's or any the editor opens) and puts them
in place of the open ones as one step that Undo takes back. Nothing is written before Save. Goombatlas leaves a world
the original game's cutscene routes, so a route's steps on paths the imported world does not have are taken out, and
the Output panel names each route that lost some. With **With its models and animations** ticked, the files that ROM
draws and walks its maps with come along where they differ from the project's, and Save writes them with the maps.
Where a module of the project has a file of its own by the same name, the editor lists those files and asks first;
without a yes the project keeps them. A copy of each such file is put in `.bigstar/backups/world-map-import-…` when
the import is read. The lower screen's diagram of a world is a picture of its own and is not brought along.

A project may itself hold such an export: sources that override words of the table of worlds. The editor looks through
every source in the enabled modules (comments aside, and but for a component that is off and the files it writes
itself) for an `ncp_` mark on an address inside the table. Where there is one it shows no maps, and refuses to save,
to turn the module on and to import, naming the sources: two things would patch the same words, and the maps shown
would be the clean ROM's and not the game's. It changes nothing of the project. The way through is to build the
project and keep that ROM, disable the overrides by hand, then turn the module on and import from the kept ROM.

A source that patches a word inside one of the game's own lists (a node's level, say) and leaves the table alone does
not stop the editor. It is named in the Output panel when the maps open. With the module off, a save that changes
anything from the patched address to the end of that list is refused, since two patches on the same words would both be
built; a mark does not say how much it writes, so the rest of the list is taken as reached. With the module on the game
reads the module's lists, and the Output panel says the source's patch no longer does anything.

A code patch may also make the table of worlds longer than eight. Each added record lies over whatever followed the
table in overlay 8, which is the start of some world's lists. A ROM opened or imported from is checked for records
past the eighth that read as a world's, and the worlds whose lists they lie over are named as possibly damaged.

### The camera's views

Overlay 8 also holds how the game's camera looks at each world: two views a world, as it is played and zoomed out, each
of four words (the height of the point looked at, the distance, the pitch, the field of view). The editor finds the
table by its shape, shows the values in the whole world's panel as tilt in degrees, distance and height in map units
and field of view in degrees, and writes them where they are: the table keeps its place and size, in a ROM and in a
project, with the module on or off. The game's eight worlds all have the same values. A view outside what the game's
camera stays sound with is refused: height within 1024 units, distance 16 to 2047, tilt 0 to 90 degrees, field of view
1 to 89; the panel's own fields are narrower. Of a world's flags the game reads two: 0x2 turns fog on, and 0x4 keeps
the camera's upright when it is tipped past overhead.

### The save patch (experimental)

The save file has one flag byte for each node and path, 25 and 30 to a world, and the game's code is compiled around
those two numbers. **Allow 50 nodes and 60 paths** adds a second file to the module, `bigstar_world_map_save.s`, which
changes the game's code at 120 places so that a world holds 50 nodes and 60 paths. It is for the USA game: the editor
adds it only where the clean ROM has the USA game's own words at every one of those places, and where no source of the
project hooks one of them.

- The save file itself is not changed. The flags of nodes 25 to 49 and paths 30 to 59 are kept in the module and saved
  in three blocks of the save chip the game leaves unused (18, 22 and 26, one a save file), each written twice with a
  checksum as the game writes its own.
- A save made without the patch loads with it: a block that is missing or damaged means nothing is open past the old
  limits, not that the save is bad.
- A save made with the patch loads without it, and in the unmodified game: what was opened past the old limits is not
  seen there, and comes back with the patch unless the file was erased or copied over meanwhile.
- A project's own code that reads the node and path flags from the save file sees the first 25 and 30 only. The coop
  project sends the save file to the second player that way, so its second player would not see the rest.

**Go back to 25 nodes and 30 paths** removes the file, once no world has more than that.
