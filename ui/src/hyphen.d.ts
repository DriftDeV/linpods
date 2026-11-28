// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
declare module 'hyphen/*' {
  const hyphenator: { hyphenateSync: (text: string) => string };
  export default hyphenator;
}
