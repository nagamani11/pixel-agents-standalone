// Validate JSON from the standalone client before a persistence operation.
function record(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function integer(value: unknown, min: number, max: number): value is number {
  return typeof value === 'number' && Number.isInteger(value) && value >= min && value <= max;
}

function color(value: unknown): boolean {
  return record(value) && [value.h, value.s, value.b, value.c].every(Number.isFinite)
    && (value.colorize === undefined || typeof value.colorize === 'boolean');
}

function validLayout(value: unknown): boolean {
  if (!record(value) || value.version !== 1 || !integer(value.cols, 1, 64) || !integer(value.rows, 1, 64)) {
    return false;
  }
  const { cols, rows, tiles, furniture, tileColors } = value;
  return Array.isArray(tiles) && tiles.length === cols * rows
    && tiles.every(tile => integer(tile, 0, 9) || tile === 255)
    && Array.isArray(furniture) && furniture.every(item =>
      record(item) && typeof item.uid === 'string' && typeof item.type === 'string'
      && integer(item.col, 0, cols - 1) && integer(item.row, 0, rows - 1)
      && (item.color === undefined || color(item.color)))
    && (tileColors === undefined || (Array.isArray(tileColors) && tileColors.length === tiles.length
      && tileColors.every(entry => entry === null || color(entry))))
    && (value.layoutRevision === undefined || integer(value.layoutRevision, 0, Number.MAX_SAFE_INTEGER));
}

function validSeats(value: unknown): boolean {
  return record(value) && Object.entries(value).every(([id, seat]) =>
    /^[1-9]\d*$/.test(id) && Number.isSafeInteger(Number(id)) && record(seat)
    && Object.keys(seat).every(key => ['palette', 'hueShift', 'seatId'].includes(key))
    && (seat.palette === undefined || integer(seat.palette, 0, 5))
    && (seat.hueShift === undefined || Number.isFinite(seat.hueShift))
    && (seat.seatId == null || typeof seat.seatId === 'string'));
}

// Imported layouts and editor saves must pass the same checks.
export function validateClientMessage(input: unknown): Record<string, unknown> | null {
  if (!record(input)) return null;
  switch (input.type) {
    case 'importLayout': {
      if (typeof input.layoutJson !== 'string') return null;
      try {
        const layout: unknown = JSON.parse(input.layoutJson);
        return validLayout(layout) ? { type: 'importLayout', layout } : null;
      } catch {
        return null;
      }
    }
    case 'saveLayout': return validLayout(input.layout) ? input : null;
    case 'saveAgentSeats': return validSeats(input.seats) ? input : null;
    case 'setSoundEnabled': return typeof input.enabled === 'boolean' ? input : null;
    default: return input;
  }
}
