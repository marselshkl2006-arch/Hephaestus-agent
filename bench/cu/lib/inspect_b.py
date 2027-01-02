# -*- coding: utf-8 -*-
# Headless-инспекция результата GUI-теста B (Blender 5.3): печатает факты о сцене.
import bpy, json

out = {"file": bpy.data.filepath, "frame_current": bpy.context.scene.frame_current,
       "objects": {}, "materials": {}, "actions": {}}

def modifier_info(m):
    info = {"name": m.name, "type": m.type}
    if m.type == "SUBSURF":
        info["kind"] = "subsurf"
        info["levels"] = m.levels
        info["render_levels"] = m.render_levels
    elif m.type == "NODES" and "array" in (m.name + " " + (m.node_group.name if m.node_group else "")).lower():
        info["kind"] = "array"
        try:
            inp = m.properties.inputs
            info["count"] = inp.Socket_5.value
            info["offset_method"] = str(inp.Socket_14.value)
            info["offset_xyz"] = [round(v, 4) for v in inp.Socket_21.value]
        except Exception as e:
            info["error"] = str(e)
    elif m.type == "ARRAY":
        info["kind"] = "array_legacy"
        info["count"] = m.count
        info["offset_xyz"] = [round(v, 4) for v in m.relative_offset_displace]
    return info

cube = bpy.data.objects.get("Cube")
if cube:
    out["objects"]["Cube"] = {
        "modifiers": [modifier_info(m) for m in cube.modifiers],
        "location": [round(v, 4) for v in cube.location],
        "scale": [round(v, 4) for v in cube.scale],
        "materials": [s.material.name for s in cube.material_slots if s.material],
    }

for mat in bpy.data.materials:
    if not mat.node_tree:
        continue
    info = {"use_nodes": bool(mat.use_nodes)}
    for node in mat.node_tree.nodes:
        if node.type == "BSDF_PRINCIPLED":
            bc = node.inputs.get("Base Color")
            me = node.inputs.get("Metallic")
            if bc is not None:
                info["base_color"] = [round(v, 3) for v in bc.default_value]
            if me is not None:
                info["metallic"] = round(me.default_value, 3)
    out["materials"][mat.name] = info

def collect_fcurves(act):
    fcs = []
    try:
        for layer in act.layers:
            for strip in layer.strips:
                for cb in strip.channelbags:
                    fcs.extend(cb.fcurves)
    except Exception:
        pass
    if not fcs:
        try:
            fcs = list(act.fcurves)
        except Exception:
            pass
    return fcs

for act in bpy.data.actions:
    fcs = []
    for fc in collect_fcurves(act):
        kps = [(round(kp.co[0], 2), round(kp.co[1], 3)) for kp in fc.keyframe_points]
        fcs.append({"data_path": fc.data_path, "array_index": fc.array_index, "keys": kps})
    out["actions"][act.name] = fcs

print("INSPECT_B=" + json.dumps(out, ensure_ascii=False))
