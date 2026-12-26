/** Answers to reads that overlap: one that a newer answer beat is dropped, and one that a newer read has only started
 *  after still counts. Reads can start faster than a slow one comes back, so taking only the newest could wait for ever. */
export function inOrder() {
  let asked = 0;
  let taken = 0;
  return {
    /** Starts a read, and returns its number. */
    ask: () => ++asked,
    /** Whether the answer to read `n` is to be shown, now that it is here. */
    take: (n: number) => {
      if (n <= taken) return false;
      taken = n;
      return true;
    },
    /** Whether no read has started since `n`. */
    newest: (n: number) => n === asked,
    /** Whether read `n` failing is to be said: not while a newer read may still answer. */
    fail: (n: number) => {
      if (n <= taken || n !== asked) return false;
      taken = n;
      return true;
    },
    /** Drops the answers of every read already on its way: what they were asked for has just changed. */
    drop: () => { taken = asked; },
  };
}
