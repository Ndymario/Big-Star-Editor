# Written by Big Star Editor and run by it in Blender, without a window, on the world map file it made: writes where
# the nodes and the paths' points are now, in the game's axes, to the file named after "--".
import json
import sys

import bpy

out = sys.argv[sys.argv.index("--") + 1]


def game(point):
    return [point.x, point.z, -point.y]


moves = {}
nodes = {}
for ob in bpy.data.objects:
    if ob.name.startswith("node_") and ob.type == "EMPTY":
        nodes[ob.name] = game(ob.matrix_world.translation)
    if ob.name.startswith("move_") and ob.type == "CURVE":
        points = []
        for spline in ob.data.splines[:1]:
            for point in list(spline.points) + list(spline.bezier_points):
                points.append(game(ob.matrix_world @ point.co.to_3d()))
        moves[ob.name] = points

scene = bpy.context.scene
with open(out, "w", encoding="utf-8") as file:
    json.dump({"format": "bigstar-world-map", "version": scene.get("bigstar_format"), "world": scene.get("bigstar_world"), "nodes": nodes, "moves": moves}, file)
