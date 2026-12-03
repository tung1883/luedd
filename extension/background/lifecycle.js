let release;

/** Resolves once stored state is back and, with nothing stored, the app has been asked. */
export const ready = new Promise(resolve => { release = resolve; });

export const markReady = () => release();
