import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { validateClientMessage as validate } from '../dist/validateUpdate.js';

const layout = JSON.parse(readFileSync(new URL('../../webview-ui/public/assets/default-layout-1.json', import.meta.url)));
test('bundled layout passes both editor and import paths', () => {
  assert.deepEqual(validate({ type: 'saveLayout', layout }).layout, layout);
  assert.deepEqual(validate({ type: 'importLayout', layoutJson: JSON.stringify(layout) }).layout, layout);
});
test('malformed layouts never reach persistence or the import broadcast', () => {
  for (const invalid of [null, {}, { ...layout, rows: 0 }, { ...layout, tiles: [] },
    { ...layout, furniture: [null] }, { ...layout, tileColors: [false] }]) {
    assert.equal(validate({ type: 'saveLayout', layout: invalid }), null);
    assert.equal(validate({ type: 'importLayout', layoutJson: JSON.stringify(invalid) }), null);
  }
  assert.equal(validate({ type: 'importLayout', layoutJson: 'invalid' }), null);
});
test('sound preference requires a boolean', () => {
  for (const enabled of [false, true]) assert.equal(validate({ type: 'setSoundEnabled', enabled }).enabled, enabled);
  assert.equal(validate({ type: 'setSoundEnabled', enabled: 'false' }), null);
});
test('seat updates support both UI formats and reject malformed entries as a batch', () => {
  const seats = { 1: { palette: 0, hueShift: 90, seatId: null }, 2: { palette: 5, seatId: 'desk' } };
  assert.deepEqual(validate({ type: 'saveAgentSeats', seats }).seats, seats);
  for (const other of [{ misc: {} }, { 3: { palette: 6 } }, { 4: { seatId: false } }]) {
    assert.equal(validate({ type: 'saveAgentSeats', seats: { ...seats, ...other } }), null);
  }
});
