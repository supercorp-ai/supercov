// The time as Supercov's runtime reads it. It keeps the clock it finds when it
// loads, so a test that is to say what time it is loads this before.
const now = Date.now;
let told = now;
Date.now = () => told();
/** The time is what `clock` says from here on; without one, the real time again. */
export function tell(clock = now) {
  told = clock;
}
