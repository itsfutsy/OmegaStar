/** An open edit box: `save` stores its words and says whether they were kept. `saving`: a save under way, or done. */
type Box = { save: () => Promise<boolean>; saving?: Promise<boolean> };

/** The edit boxes open on each card, by their slot: `file` for its draft, `item:<id>` for one on its list. */
const openBoxes = new Map<string, Map<string, Box>>();
const savesInFlight = new Map<string, Promise<boolean>>();

const cardKey = (runId: string, index: number) => `${runId}:${index}`;

export function registerEditBox(runId: string, index: number, slot: string, save: () => Promise<boolean>): () => void {
  const card = cardKey(runId, index);
  const box: Box = { save };
  const boxes = openBoxes.get(card) ?? new Map<string, Box>();
  openBoxes.set(card, boxes.set(slot, box));
  return () => {
    if (boxes.get(slot) === box) boxes.delete(slot);
    if (!boxes.size && openBoxes.get(card) === boxes) openBoxes.delete(card);
  };
}

/** Saves a box once, however often it is asked: it only closes on the next render. A refused save can be tried again. */
function saveOnce(box: Box): Promise<boolean> {
  return (box.saving ??= box.save().then((saved) => {
    if (!saved) box.saving = undefined;
    return saved;
  }));
}

async function saveInTurn(boxes: Box[]): Promise<boolean> {
  for (const box of boxes) if (!(await saveOnce(box))) return false;
  return true;
}

/** Saves one open box of a card. True when nothing is left to save. */
export function saveBox(runId: string, index: number, slot: string): Promise<boolean> {
  const box = openBoxes.get(cardKey(runId, index))?.get(slot);
  return box ? saveOnce(box) : Promise.resolve(true);
}

/** Saves every box open on a card now, one after another, and stops at the first that fails. Leaving the card before
 *  the last is saved closes them all, but their words still go out with the answer, so they are saved all the same. */
export function saveEdit(runId: string, index: number): Promise<boolean> {
  const card = cardKey(runId, index);
  let going = savesInFlight.get(card);
  if (!going) {
    going = saveInTurn([...(openBoxes.get(card)?.values() ?? [])]).finally(() => savesInFlight.delete(card));
    savesInFlight.set(card, going);
  }
  return going;
}

/** Saves every box open on these cards now. True when all of them were kept. */
export async function saveEdits(cards: { run: { id: string }; index: number }[]): Promise<boolean> {
  return (await Promise.all(cards.map((c) => saveEdit(c.run.id, c.index)))).every(Boolean);
}

export const savingEdit = (runId: string, index: number): boolean => savesInFlight.has(cardKey(runId, index));
