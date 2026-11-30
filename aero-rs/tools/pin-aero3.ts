// Prints the aero-3 numbers aero-rs's tests pin (weather.rs, clouds.rs), straight from aero-3's
// own modules under Bun. Rerun after aero-3's weather.ts or clouds.ts changes and paste the new
// values into the tests.   bun aero-rs/tools/pin-aero3.ts   (needs `bun install` in aero-3)
//
// createClouds wants a browser and a GPU: the canvas, image and fetch calls it makes for the
// sprite sheet are stubbed, and Babylon's NullEngine stands in for the GPU. Only the layout
// (count, sizes, cells) is read back; positions are set on the first update, which never runs.
const AERO3 = new URL('../../aero-3/', import.meta.url).pathname;
const babylon = (m: string) => import(`${AERO3}node_modules/@babylonjs/core/${m}.js`);

Object.assign(globalThis, {
	OffscreenCanvas: class {
		getContext() {
			return { drawImage() {} };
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
// Babylon's sprite effect fails to load its shader under NullEngine after this; the numbers are already out.
process.exit(0);
