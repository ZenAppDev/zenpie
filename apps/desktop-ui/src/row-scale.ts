/** From this many entities on, a list of them turns dense. See the row scale in DESIGN.md. */
export const DENSE_FROM = 6;

/** The height, the title and the character box of an entity row: an agent, a vendor, a model group. */
export function entityScale(count: number) {
  return count >= DENSE_FROM
    ? { dense: true, row: 'min-h-[64px]', title: 'text-[14px]', box: 30 }
    : { dense: false, row: 'min-h-[80px]', title: 'text-[15.5px]', box: 38 };
}
