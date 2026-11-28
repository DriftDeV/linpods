// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
/* Bridge to the Tauri shell (app.withGlobalTauri): the page sends with the "send" command and receives the
   shell's "message" events aimed at its own window (emit_to its label) or at every window (emit). The main window,
   the popup and the OSD each get only their own messages. Without window.__TAURI__ (a plain browser) both are
   no-ops. */
import type { MainToHost, OsdToHost, PopupToHost } from './protocol';

type Tauri = {
  core: {
    invoke(cmd: string, args?: Record<string, unknown>): Promise<unknown>;
  };
  webviewWindow: {
    getCurrentWebviewWindow(): {
      listen(
        event: string,
        handler: (e: { payload: unknown }) => void,
      ): Promise<() => void>;
    };
  };
};

declare global {
  // oxlint-disable-next-line consistent-type-definitions
  interface Window {
    __TAURI__?: Tauri;
  }
}

const tauri = window.__TAURI__;
// listen() registers asynchronously: sends wait for it, so the host's answer to "ready" can't arrive unheard.
let listening: Promise<unknown> = Promise.resolve();

export const post = (message: MainToHost | PopupToHost | OsdToHost): void => {
  if (tauri) {
    listening = listening
      .then(() => tauri.core.invoke('send', { message }))
      .catch((e: unknown) => {
        console.error('send failed', message.type, e);
      });
  }
};

export const listen = <M>(apply: (message: M) => void): void => {
  if (tauri) {
    // A global listen() would also hear what the shell emits to the other windows.
    const own = tauri.webviewWindow.getCurrentWebviewWindow();
    listening = own.listen('message', (e) => {
      // The shell may emit the JSON object itself or its serialized text.
      apply(
        (typeof e.payload === 'string' ? JSON.parse(e.payload) : e.payload) as M,
      );
    });
  }
};
