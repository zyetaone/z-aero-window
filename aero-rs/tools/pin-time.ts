// Writes the rows ephemeris.rs and flight.rs pin, from aero-3's own functions:
//   bun aero-rs/tools/pin-time.ts     (rewrites tools/pin-time.sky.in and tools/pin-time.slot.in)
const AERO3 = new URL('../../aero-3/', import.meta.url).pathname;
const { sunAt, moonAt } = await import(`${AERO3}src/world/sky/ephemeris.ts`);
const { destinationAt, slotAt } = await import(`${AERO3}src/flight/places.ts`);
const here = new URL('./', import.meta.url).pathname;
const spots = [[17.385, 78.4867], [25.2048, 55.2708], [39.7392, -104.9903], [-33.87, 151.21], [64.1, -21.9]];
const starts = [Date.UTC(2024, 1, 29, 3), Date.UTC(2025, 11, 31, 23, 59), Date.UTC(2026, 0, 1, 0, 0, 1), Date.UTC(2026, 5, 21, 12), Date.UTC(2026, 11, 2, 3, 30), Date.UTC(2027, 2, 20, 18), Date.UTC(2028, 1, 29, 12), Date.UTC(2031, 8, 9, 7, 7), Date.UTC(2040, 6, 4, 22)];
const sky = starts.flatMap((ms, i) => spots.map(([lat, lon], j) => {
	const t = ms + (i * 5 + j) * 4_321_987;
	const [s, m] = [sunAt(t, lat, lon), moonAt(t, lat, lon)];
	return [t, lat, lon, s.x, s.y, s.z, s.elevationDeg, m.x, m.y, m.z, m.elevationDeg, m.illumination];
}));
const f = (n: number) => (Number.isInteger(n) ? `${n}.0` : `${n}`);
await Bun.write(`${here}pin-time.sky.in`, `[\n${sky.map((r) => `[${r.map(f).join(', ')}]`).join(',\n')}\n]\n`);
const ids = ['hyderabad', 'mumbai', 'dubai', 'dallas', 'phoenix', 'denver', 'las_vegas', 'chicago_midway'];
const slots = Array.from({ length: 60 }, (_, i) => {
	const sec = 1_700_000_000 + i * 9_999_991 + (i % 7) * 599;
	return [sec, slotAt(sec), ids.indexOf(destinationAt(sec))];
});
await Bun.write(`${here}pin-time.slot.in`, `[\n${slots.map((r) => `[${r.map(f).join(', ')}]`).join(',\n')}\n]\n`);
const { strikeAt } = await import(`${AERO3}src/flight/storm.ts`);
const storm = [123456789, 2040506070].flatMap((seed) => Array.from({ length: 1600 }, (_, i) => {
	const sec = 1_790_000_000 + i * 0.25 + 0.013;
	const s = strikeAt(seed, sec);
	return [seed, sec, s?.flash ?? 0, s?.x ?? 0, s?.z ?? 0];
}));
await Bun.write(`${here}pin-time.storm.in`, `[\n${storm.map((r) => `[${r.map(f).join(', ')}]`).join(',\n')}\n]\n`);
console.log(sky.length, 'sky rows,', slots.length, 'slot rows');
