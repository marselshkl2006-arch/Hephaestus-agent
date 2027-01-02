# -*- coding: utf-8 -*-
# Headless-инспекция результата C (Blender 5.3): Array Count/Offset и Base Color куба.
import bpy, json

cube = bpy.data.objects.get("Cube")
res = {"file": bpy.data.filepath, "frame_current": bpy.context.scene.frame_current,
       "array": None, "base_color": None, "material": None}
if cube:
    for m in cube.modifiers:
        if m.type == "NODES" and "array" in (m.name + " " + (m.node_group.name if m.node_group else "")).lower():
            inp = m.properties.inputs
            res["array"] = {
                "count": inp.Socket_5.value,
                "offset_method": str(inp.Socket_14.value),
                "x": round(inp.Socket_21.value[0], 3),
                "y": round(inp.Socket_21.value[1], 3),
                "z": round(inp.Socket_21.value[2], 3),
            }
        elif m.type == "ARRAY":
            res["array"] = {
                "count": m.count,
                "x": round(m.relative_offset_displace[0], 3),
                "y": round(m.relative_offset_displace[1], 3),
                "z": round(m.relative_offset_displace[2], 3),
            }
    for s in cube.material_slots:
        mat = s.material
        if mat and mat.node_tree:
            for node in mat.node_tree.nodes:
                if node.type == "BSDF_PRINCIPLED":
                    bc = node.inputs.get("Base Color")
                    if bc is not None:
                        res["base_color"] = [round(v, 3) for v in bc.default_value]
                        res["material"] = mat.name
print("INSPECT_C=" + json.dumps(res))
