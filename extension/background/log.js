const VERBOSE = false;
const PREFIX = "[luedd]";

export const log = {
  debug: (...args) => { if (VERBOSE) console.debug(PREFIX, ...args); },
  warn: (...args) => console.warn(PREFIX, ...args),
};

/** For event handlers and background tasks whose failure should only be noted. */
export const guard = (label, task) => (...args) =>
  Promise.resolve()
    .then(() => task(...args))
    .catch(error => log.warn(label, error?.message || error));
