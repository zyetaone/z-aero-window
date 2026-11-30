// Prints the aero-3 numbers aero-rs's tests pin (weather.rs, clouds.rs), straight from aero-3's
// own modules under Bun. Rerun after aero-3's weather.ts or clouds.ts changes and paste the new
// values into the tests.   bun aero-rs/tools/pin-aero3.ts   (needs `bun install` in aero-3)
//
// createClouds wants a browser and a GPU: the canvas, image and fetch calls it makes for the
// sprite sheet are stubbed, and Babylon's NullEngine stands in for the GPU. Only the layout
// (count, sizes, cells) is read back; positions are set on the first update, which never runs.
const AERO3 = new URL('../../aero-3/', import.meta.url).pathname;
const babylon = (m: string) => import(`${AERO3}node_modules/@babylonjs/core/${m}.js`);

// A 2D context that accepts every call: the sprite sheet and the buildings' DynamicTextures draw into it.
const ctx2d: any = new Proxy({}, { get: (_, k) => (k === 'createRadialGradient' ? () => ({ addColorStop() {} }) : () => {}), set: () => true });
Object.assign(globalThis, {
	OffscreenCanvas: class {
		width = 1;
		height = 1;
		getContext() {
			return ctx2d;
		}
		async convertToBlob() {
			return new Blob([]);
		}
	},
	createImageBitmap: async () => ({}),
	fetch: async () => ({ blob: async () => new Blob([]) })
});
URL.createObjectURL = () => 'data:,';

const [{ NullEngine }, { Scene }, { FreeCamera }, { DirectionalLight }, { Vector3 }] = await Promise.all(
	['Engines/nullEngine', 'scene', 'Cameras/freeCamera', 'Lights/directionalLight', 'Maths/math.vector'].map(babylon)
);
const { weatherFor } = await import(`${AERO3}src/flight/weather.ts`);
const { createClouds } = await import(`${AERO3}src/world/sky/clouds/clouds.ts`);

const scene = new Scene(new NullEngine());
const camera = new FreeCamera('camera', new Vector3(0, 7000, 0), scene);
const sun = new DirectionalLight('sun', new Vector3(0, -1, 0), scene);
const ms = 1_790_000_000 * 1000;
for (const [place, named] of [['hyderabad', 'scattered'], ['mumbai', 'storm'], ['dubai', null]] as const) {
	const w = weatherFor(place, ms, named);
	// Ground flat at 500 m with no curve: the count and the sizes do not depend on the ground.
	await createClouds(scene, camera, sun, [100, -200], 500 + w.deckM, () => 500, () => 0, w, 1);
	const sprites = scene.spriteManagers!.at(-1)!.sprites;
	console.log(
		JSON.stringify({
			place,
			named,
			weather: { name: w.name, seed: w.seed, layout: w.layout, deckM: w.deckM, wind: w.wind, windDir: w.windDir },
			puffs: sprites.length,
			firstWidth: sprites[0].width,
			lastWidth: sprites.at(-1).width
		})
	);
}
// Buildings: createBuildings on Hyderabad's pack, uncapped (the bench never sets ?caps=1), flat ground.
const { createBuildings } = await import(`${AERO3}src/world/city/buildings.ts`);
const { gridsFor, mercX, mercY } = await import(`${AERO3}src/world/ground/mercator.ts`);
const [lat, lon] = [17.4435, 78.3772];
const { near } = gridsFor(lat, lon);
const [mx0, my0] = [(near.x0 + near.span / 2) / 2 ** 10, (near.y0 + near.span / 2) / 2 ** 10];
const mPerMerc = 40_075_017 * Math.cos((lat * Math.PI) / 180);
const project = (lo: number, la: number): [number, number] => [(mercX(lo) - mx0) * mPerMerc, -(mercY(la) - my0) * mPerMerc];
const features = (await Bun.file(`${AERO3}data/buildings/hyderabad.geojson`).json()).features;
const b = createBuildings(features, project, () => 0, scene, null);
const mesh = b.meshes[0]!;
console.log(
	JSON.stringify({
		buildings: features.length,
		vertices: mesh.getTotalVertices(),
		indices: mesh.getTotalIndices(),
		windows: b.windows.length / 3,
		roofLights: b.roofLights.length / 3,
		firstWindow: b.windows.slice(0, 3),
		lastRoofLight: b.roofLights.slice(-3)
	})
);
// Street lamps: createLights on Hyderabad's road pack alone (no roofs, windows or far towns), uncapped, flat ground.
const { createLights } = await import(`${AERO3}src/world/city/lights.ts`);
const roads = (await Bun.file(`${AERO3}../data/roads/hyderabad.geojson`).json()).features;
const lamps = createLights(roads, project, () => 0, scene).mesh;
const lp = lamps.getVerticesData('position')!;
const lc = lamps.getVerticesData('color')!;
console.log(JSON.stringify({ roads: roads.length, streetLamps: lamps.getTotalVertices(), first: [...lp.slice(0, 3), ...lc.slice(0, 4)], last: [...lp.slice(-3), ...lc.slice(-4)] }));
// Stars: createStars over Hyderabad, turned to `ms` at full brightness; the first catalogue star and the last galaxy grain.
const { createStars } = await import(`${AERO3}src/world/sky/stars.ts`);
const stars = await createStars(scene, camera, lat, lon);
stars.update(ms, 1);
const sky = scene.getMeshByName('stars')!;
const sp = sky.getVerticesData('position')!;
const sc = sky.getVerticesData('color')!;
console.log(JSON.stringify({ stars: sky.getTotalVertices(), first: [...sp.slice(0, 3), ...sc.slice(0, 3)], last: [...sp.slice(-3), ...sc.slice(-4, -1)] }));
// Babylon's sprite effect fails to load its shader under NullEngine after this; the numbers are already out.
process.exit(0);
