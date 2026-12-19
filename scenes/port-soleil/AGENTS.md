# Port Soleil geometry

- Give each exposed surface one owner. For adjacent boxes, compare both ends on each local axis using `position ± scale / 2`. Account for parent rotations and repeated or mirrored pieces.
- Where parts meet, terminate one part at the inside face of the other. Derive shared edges from common dimensions. Keep shelves, trim and fasteners inside the backing's outer face.
- Give visible overlays real thickness and clearance. Check both faces and the edges from oblique angles. Avoid overlapping coplanar faces and tiny depth offsets that disappear at distance.
- Check moving parts at both endpoints and through their sweep. Leave separate tracks for sliding panels and a continuous seal when closed.
- Fix repeated defects in the shared prefab. Keep geometry calculations at scene construction time.
