export function createSpectrumSampler(binCount: number, bars: number) {
  const starts: number[] = [];
  const ends: number[] = [];
  const levels: number[] = [];
  for (let bar = 0; bar < bars; bar++) {
    const start = bar === 0 ? 0 : Math.round(binCount ** (bar / bars));
    const end =
      bar === bars - 1
        ? binCount
        : Math.max(start + 1, Math.round(binCount ** ((bar + 1) / bars)));
    starts.push(start);
    ends.push(Math.min(end, binCount));
    levels.push(0);
  }
  return (bins: Uint8Array): number[] => {
    for (let bar = 0; bar < bars; bar++) {
      let peak = 0;
      for (let bin = starts[bar]!; bin < ends[bar]!; bin++) {
        peak = Math.max(peak, bins[bin] ?? 0);
      }
      levels[bar] = peak;
    }
    return levels;
  };
}
