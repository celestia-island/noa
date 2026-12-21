import type { HTableColumn } from "@celestia-island/hikari";

/**
 * Column helper for the list scaffold.
 *
 * `HkAdminTablePage` declares its own `HTableColumn` (key/title/width/sortable/
 * align/copyable) and forwards the objects to `HTable` untouched — and HTable
 * DOES understand `singleLine` / `minWidth` (the 2026-12-05 ruling: identity
 * columns never wrap, they ellipsize against a width). The scaffold's local
 * type simply predates those two fields, so the console widens it here instead
 * of hand-rolling tables. This is the documented upstream gap: when
 * `HTableColumn` grows the fields, this helper collapses into a plain type
 * alias and the call sites stay the same.
 */
export type NoaTableColumn = HTableColumn & {
  /** One-line cell: clips to an ellipsis instead of wrapping. */
  singleLine?: boolean;
  /** Floor width for a `singleLine` column. */
  minWidth?: string;
};

export function tableColumns(columns: NoaTableColumn[]): HTableColumn[] {
  return columns as HTableColumn[];
}
