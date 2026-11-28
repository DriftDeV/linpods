// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
import { PairSteps } from '../components/common';
import { post } from '../host';
import { Icon } from '../icons';
import type { Page } from './page';

export const createPairGuide = (): Page => {
  const el = (
    <div class="wp-page">
      <div class="wp-empty">
        <PairSteps />
        <div class="wp-empty__actions">
          <button
            type="button"
            class="wp-btn wp-btn--primary wp-btn--lg wp-btn--block"
            onclick={() => {
              // Linux has no "Add a device" wizard: pairing happens in the desktop's Bluetooth settings.
              post({ type: 'openBluetoothSettings' });
            }}
          >
            <Icon name="bluetooth" />
            <span l:text="empty.openBluetooth" />
          </button>
        </div>
      </div>
    </div>
  ) as HTMLDivElement;

  return { el, sections: {} };
};
