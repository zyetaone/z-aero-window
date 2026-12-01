// Prints the camera and wing-tip numbers main.rs's airframe test pins, from Babylon's own
// transforms under NullEngine: main.ts's aircraft × seat camera, and world/wing.ts's mount → root
// → tip chain, for a right-window and a left-window pose.   bun aero-rs/tools/pin-wing.ts
// wing.ts keeps its constants private, so WING_SCALE, EYE and TIP are copied here; recopy if it changes.
const AERO3 = new URL('../../aero-3/', import.meta.url).pathname;
const babylon = (m: string) => import(`${AERO3}node_modules/@babylonjs/core/${m}.js`);
const [{ NullEngine }, { Scene }, { TransformNode }, { Quaternion, Vector3 }] = await Promise.all(
	['Engines/nullEngine', 'scene', 'Meshes/transformNode', 'Maths/math.vector'].map(babylon)
);
const scene = new Scene(new NullEngine());

const WING_SCALE = 10;
const EYE = new Vector3(-8.5, 2.4, -5.5); // the 'behind' row
const TIP = new Vector3(7, 0.55, -3.5);
const mount = new TransformNode('seat', scene);
const root = new TransformNode('root', scene);
const tip = new TransformNode('tip', scene);
root.parent = mount;
tip.parent = root;
tip.position.copyFrom(TIP);
root.rotation.set(0, -Math.PI / 2, 0);
root.scaling.setAll(WING_SCALE);
root.position.set(EYE.z * WING_SCALE, -EYE.y * WING_SCALE, -EYE.x * WING_SCALE);

for (const [heading, bank, ridePitch, rideRoll, look, paneYaw, seatPitch] of [
	[0.7, 0.08, 0.01, -0.02, 1.9, (24 * Math.PI) / 180, 0.12],
	[-2.2, -0.05, -0.004, 0.006, -1.4, 0, 0.12]
]) {
	const eye = new Vector3(1200, 6500, -800);
	const aircraft = Quaternion.RotationYawPitchRoll(heading, ridePitch, -bank + rideRoll);
	const cam = aircraft.multiply(Quaternion.RotationYawPitchRoll(look + paneYaw, seatPitch, 0));
	const side = Math.sign(Math.sin(look)) || 1;
	// wing.update, verbatim in effect.
	mount.position.copyFrom(eye);
	const q = Quaternion.RotationYawPitchRoll(side * (Math.PI / 2), 0, 0);
	mount.rotationQuaternion = aircraft.multiply(q);
	mount.scaling.x = side;
	tip.computeWorldMatrix(true);
	const t = tip.getAbsolutePosition().subtract(eye);
	const f = Vector3.Forward().applyRotationQuaternion(cam);
	const u = Vector3.Up().applyRotationQuaternion(cam);
	console.log(JSON.stringify([heading, bank, ridePitch, rideRoll, look, paneYaw, seatPitch, f.x, f.y, f.z, u.x, u.y, u.z, t.x, t.y, t.z]));
}
process.exit(0);
