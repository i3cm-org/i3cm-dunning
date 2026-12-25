/** What `issueWaiting` answers. */
export interface Answer {
  issued: Array<{ id: string; number: string }>;
  skipped: Array<{ id: string; why: string[] }>;
  left: string[];
}

/** How many entries go into one call. */
export const PORTION = 8;

/**
 * Issues all of `ids` in calls of a few each. One bad entry makes a call fail as a whole: its entries
 * are then tried one by one, and only the bad one is told to `failed`. An error that is not about an
 * entry ends the run. `going` is asked before every call.
 */
export async function issueAll(
  ids: string[],
  call: (ids: string[]) => Promise<Answer>,
  told: { answer: (a: Answer) => void; failed: (id: string, error: unknown) => void; going: () => boolean },
): Promise<void> {
  let rest = [...ids];
  let alone = 0;
  while (rest.length > 0 && told.going()) {
    const some = rest.slice(0, alone > 0 ? 1 : PORTION);
    try {
      const answer = await call(some);
      rest = [...answer.left, ...rest.slice(some.length)];
      told.answer(answer);
      if (alone > 0) alone -= 1;
    } catch (e) {
      const status = (e as { status?: number }).status;
      if (some.length > 1) {
        alone = some.length;
        continue;
      }
      if (![400, 404, 409, 422].includes(status ?? 0)) throw e;
      told.failed(some[0] ?? "", e);
      rest = rest.slice(1);
      if (alone > 0) alone -= 1;
    }
  }
}
