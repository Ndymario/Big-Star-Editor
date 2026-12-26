# Written by Big Star Editor and run by it in Blender: builds a world map to edit from the files beside it.
# The game's axes are x right, y up, z toward the viewer; Blender's are x right, y away, z up.
import json
import os

import bpy

here = os.path.dirname(os.path.abspath(__file__))
with open(os.path.join(here, "scene.json"), encoding="utf-8") as file:
    scene = json.load(file)


def placed(point):
    x, y, z = point
    return (x, -z, y)


def collection(name):
    made = bpy.data.collections.new(name)
    bpy.context.scene.collection.children.link(made)
    return made


for ob in list(bpy.data.objects):
    bpy.data.objects.remove(ob, do_unlink=True)

# What the game draws, to see where things are. It is not read back, so it cannot be picked by accident.
before = set(bpy.data.objects)
bpy.ops.import_scene.gltf(filepath=os.path.join(here, "world.glb"))
reference = collection("Reference")
for ob in set(bpy.data.objects) - before:
    for other in list(ob.users_collection):
        other.objects.unlink(ob)
    reference.objects.link(ob)
    ob.hide_select = True

nodes = collection("Nodes")
for index, point in enumerate(scene["nodes"]):
    ob = bpy.data.objects.new("node_%02d" % index, None)
    ob.empty_display_type = "SPHERE"
    ob.empty_display_size = 6
    ob.location = placed(point)
    ob.show_name = True
    ob.show_in_front = True
    nodes.objects.link(ob)

# A path is a line with one point for each frame of the walk along it: more points, a slower walk.
paths = collection("Paths")
for index, points in enumerate(scene["moves"]):
    curve = bpy.data.curves.new("move_%02d" % index, "CURVE")
    curve.dimensions = "3D"
    spline = curve.splines.new("POLY")
    spline.points.add(len(points) - 1)
    for point, at in zip(spline.points, points):
        point.co = (*placed(at), 1.0)
    ob = bpy.data.objects.new("move_%02d" % index, curve)
    ob.show_name = True
    ob.show_in_front = True
    paths.objects.link(ob)

# Blender's default view transform (Filmic or AgX) dulls colours; Standard shows the textures as the game does.
bpy.context.scene.view_settings.view_transform = "Standard"
bpy.context.scene.view_settings.look = "None"
bpy.context.scene["bigstar_world"] = scene["world"]
bpy.context.scene["bigstar_format"] = scene["version"]

# Without a window (a test) there is no view to set up.
for window in bpy.context.window_manager.windows:
    for area in window.screen.areas:
        if area.type == "VIEW_3D":
            area.spaces.active.shading.type = "MATERIAL"
            area.spaces.active.clip_end = 10000

bpy.ops.wm.save_as_mainfile(filepath=os.path.join(here, "world.blend"))
