// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
import { Note } from '../components/common';
import { createSegmented } from '../components/segmented';
import { createSwitchRow } from '../components/switchRow';
import { setChecked, setDisabled, setHidden, setText } from '../dom';
import { post } from '../host';
import { t } from '../i18n';
import { Icon } from '../icons';
import type { Theme } from '../protocol';
import { current, live, store } from '../state';
import { getTheme, getUseAccent, setThemePrefs } from '../theme';
import type { Ctx, Page } from './page';

export const createWindowsSettings = (ctx: Ctx): Page => {
  // Linux: the device section keeps only low audio latency (silence kept flowing to the AirPods). No Hands-Free,
  // low mic latency or HD voice: A2DP stays on and the stereo mic is linpods' own PipeWire source. No Updates
  // section (the package manager updates linpods).
  let deviceGroup!: HTMLElement;
  let forDevice!: HTMLHeadingElement;
  const latency = createSwitchRow({
    id: 'latencyTitle',
    title: 'windows.latency',
    desc: 'windows.latencyDesc',
    stack: true,
    onChange: (value) => {
      const d = current();
      if (d) {
        d.host.lowLatency = value;
        post({ type: 'setHostSetting', id: d.id, name: 'lowLatency', value });
        ctx.update('windows');
      }
    },
  });
  const latencyNote = Note({ label: 'windows.latencyNote', warning: true });
  latencyNote.hidden = true;
  latency.row.append(latencyNote);
  let langValue!: HTMLSpanElement;
  let toLanguage!: HTMLButtonElement;
  let toMicModes!: HTMLButtonElement;
  let toMixer!: HTMLButtonElement;
  let toHotkeys!: HTMLButtonElement;
  const startup = createSwitchRow({
    id: 'startupTitle',
    title: 'windows.startup',
    desc: 'windows.startupDesc',
    onChange: (value) => {
      store.startup = value;
      post({ type: 'setStartup', value });
    },
  });
  const accent = createSwitchRow({
    id: 'accentTitle',
    title: 'windows.accent',
    desc: 'windows.accentDesc',
    onChange: (value) => {
      setThemePrefs({ useAccent: value });
      post({ type: 'setAccent', value });
    },
  });
  const theme = createSegmented<Theme>({
    name: 'theme',
    legend: 'windows.theme',
    items: [
      { value: 'light', label: 'windows.themeLight' },
      { value: 'dark', label: 'windows.themeDark' },
      { value: 'auto', label: 'windows.themeAuto' },
    ],
    onChange: (value) => {
      setThemePrefs({ theme: value });
      post({ type: 'setTheme', theme: value });
    },
  });

  const el = (
    <div class="wp-page">
      <section class="wp-group" ref={deviceGroup}>
        <h2 class="wp-group__title" ref={forDevice} />
        <div class="wp-list">{latency.row}</div>
      </section>
      <section class="wp-group">
        <h2 class="wp-group__title" l:text="app.name" />
        <div class="wp-list">
          <button
            type="button"
            class="wp-row wp-row--nav"
            ref={toMicModes}
            onclick={() => {
              ctx.go('micModes');
            }}
          >
            <span class="wp-row__text">
              <span class="wp-row__title" l:text="mic.modes" />
              <span class="wp-row__desc" l:text="mic.modesDesc" />
            </span>
            <span class="wp-row__end">
              <Icon name="chevron-right" />
            </span>
          </button>
          <button
            type="button"
            class="wp-row wp-row--nav"
            ref={toMixer}
            onclick={() => {
              ctx.go('mixer');
            }}
          >
            <span class="wp-row__text">
              <span class="wp-row__title" l:text="mixer.title" />
              <span class="wp-row__desc" l:text="mixer.desc" />
            </span>
            <span class="wp-row__end">
              <Icon name="chevron-right" />
            </span>
          </button>
          <button
            type="button"
            class="wp-row wp-row--nav"
            ref={toHotkeys}
            onclick={() => {
              ctx.go('hotkeys');
            }}
          >
            <span class="wp-row__text">
              <span class="wp-row__title" l:text="hotkeys.title" />
              <span class="wp-row__desc" l:text="hotkeys.desc" />
            </span>
            <span class="wp-row__end">
              <Icon name="chevron-right" />
            </span>
          </button>
          {startup.row}
          <div class="wp-row wp-row--stack">
            <div class="wp-row__head">
              <div class="wp-row__text">
                <span class="wp-row__title" l:text="windows.theme" />
                <span class="wp-row__desc" l:text="windows.themeDesc" />
              </div>
            </div>
            {theme.el}
          </div>
          <button
            type="button"
            class="wp-row wp-row--nav"
            ref={toLanguage}
            onclick={() => {
              ctx.go('language');
            }}
          >
            <span class="wp-row__text">
              <span class="wp-row__title" l:text="lang.title" />
            </span>
            <span class="wp-row__end">
              <span class="wp-row__value" ref={langValue} />
              <Icon name="chevron-right" />
            </span>
          </button>
          {accent.row}
        </div>
      </section>
    </div>
  ) as HTMLDivElement;

  const render = (): void => {
    const d = current();
    setHidden(deviceGroup, !d);
    if (d) {
      setText(forDevice, t('windows.forDevice', { name: d.name }));
      setChecked(latency.input, d.host.lowLatency);
      setDisabled(latency.input, !live(d));
      setHidden(latencyNote, !d.host.lowLatency);
    }
    setChecked(startup.input, store.startup);
    theme.set(getTheme());
    setChecked(accent.input, getUseAccent());
    const lang = store.languageByCode.get(store.language);
    setText(langValue, lang ? lang.originalName : t('lang.sameAsWindows'));
  };

  return {
    el,
    sections: { windows: render },
    returnFocus: (from) =>
      from === 'language'
        ? toLanguage
        : from === 'micModes'
          ? toMicModes
          : from === 'mixer'
            ? toMixer
            : from === 'hotkeys'
              ? toHotkeys
              : null,
  };
};
