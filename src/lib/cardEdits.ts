type Save = () => Promise<boolean>;

/** The edit boxes open on each card, by their slot: `file` for its draft, `item:<id>` for one on its list. */
const openBoxes = new Map<string, Map<string, Save>>();
const savesInFlight = new Map<string, Promise<boolean>>();

const cardKey = (runId: string, index: number) => `${runId}:${index}`;

/** Runs `save` as `key`, or joins the one already under way. */
function once(key: string, save: Save): Promise<boolean> {
  let going = savesInFlight.get(key);
  if (!going) {
    going = save().finally(() => savesInFlight.delete(key));
    savesInFlight.set(key, going);
  }
  return going;
}

export function registerEditBox(runId: string, index: number, slot: string, save: Save): () => void {
  const card = cardKey(runId, index);
  const boxes = openBoxes.get(card) ?? new Map<string, Save>();
  openBoxes.set(card, boxes.set(slot, save));
  return () => {
    if (boxes.get(slot) === save) boxes.delete(slot);
    if (!boxes.size && openBoxes.get(card) === boxes) openBoxes.delete(card);
  };
}

/** Saves one open box of a card. True when nothing is left to save. */
export function saveBox(runId: string, index: number, slot: string): Promise<boolean> {
  const card = cardKey(runId, index);
  const boxes = openBoxes.get(card);
  const save = boxes?.get(slot);
  if (!boxes || !save) return Promise.resolve(true);
  return once(`${card}/${slot}`, async () => {
    const saved = await save();
    // The box itself only closes on the next render, and an answer before then would save it again.
    if (saved) boxes.delete(slot);
    return saved;
  });
}

/** Saves every open box of a card, one after another, and stops at the first that fails. */
export function saveEdit(runId: string, index: number): Promise<boolean> {
  const card = cardKey(runId, index);
  return once(card, async () => {
    for (const slot of [...(openBoxes.get(card)?.keys() ?? [])]) if (!(await saveBox(runId, index, slot))) return false;
    return true;
  });
}

/** Saves every open box of these cards, and stops at the first that fails. */
export async function saveEdits(cards: { run: { id: string }; index: number }[]): Promise<boolean> {
  for (const c of cards) if (!(await saveEdit(c.run.id, c.index))) return false;
  return true;
}

export const savingEdit = (runId: string, index: number): boolean => savesInFlight.has(cardKey(runId, index));
