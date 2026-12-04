import { describe, expect, it } from 'vitest';
import { automixBassCuts, automixGains, automixTrebleCuts, BASS_CUT_HZ, BASS_OPEN_HZ, TREBLE_OPEN_HZ, TREBLE_TAME_HZ } from './automix';

describe('automix DSP curves', () => {
  it('caps summed amplitude to prevent midpoint clipping', () => {
    for (let i = 0; i <= 10; i++) {
      const p = i / 10;
      const gNoSwap = automixGains(p, false);
      expect(gNoSwap.out + gNoSwap.inc).toBeLessThanOrEqual(1.2001);
      const gSwap = automixGains(p, true);
      expect(gSwap.out + gSwap.inc).toBeLessThanOrEqual(1.4001);
    }
    expect(automixGains(0).out).toBeCloseTo(1, 5);
    expect(automixGains(0).inc).toBeCloseTo(0, 5);
    expect(automixGains(1).out).toBeCloseTo(0, 5);
    expect(automixGains(1).inc).toBeCloseTo(1, 5);
  });

  it('swaps bass smoothly around the midpoint', () => {
    const start = automixBassCuts(0);
    expect(start.outHz).toBe(BASS_OPEN_HZ);
    expect(start.incHz).toBe(BASS_CUT_HZ);

    const mid = automixBassCuts(0.5);
    expect(mid.outHz).toBeCloseTo((BASS_OPEN_HZ + BASS_CUT_HZ) / 2, 1);
    expect(mid.incHz).toBeCloseTo((BASS_OPEN_HZ + BASS_CUT_HZ) / 2, 1);

    const end = automixBassCuts(1);
    expect(end.outHz).toBe(BASS_CUT_HZ);
    expect(end.incHz).toBe(BASS_OPEN_HZ);
  });

  it('tames treble smoothly during overlap', () => {
    const start = automixTrebleCuts(0);
    expect(start.outHz).toBe(TREBLE_OPEN_HZ);
    expect(start.incHz).toBe(TREBLE_TAME_HZ);

    const end = automixTrebleCuts(1);
    expect(end.outHz).toBe(TREBLE_TAME_HZ);
    expect(end.incHz).toBe(TREBLE_OPEN_HZ);
  });
});
