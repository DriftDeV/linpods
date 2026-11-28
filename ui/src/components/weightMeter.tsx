// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
import type { Weight } from '../protocol';

const FILLED: Record<Weight, number> = {
  light: 1,
  medium: 2,
  heavy: 3,
  veryHeavy: 4,
};
const BARS = 4;

export const WeightMeter = (weight: Weight): HTMLSpanElement => {
  const el = (
    <span class="wp-meter" role="img" l:aria-label={`mic.weight.${weight}`} />
  ) as HTMLSpanElement;
  for (let i = 0; i < BARS; i++) {
    el.append(
      <span
        class={i < FILLED[weight] ? 'wp-meter__bar is-on' : 'wp-meter__bar'}
      />,
    );
  }

  return el;
};
