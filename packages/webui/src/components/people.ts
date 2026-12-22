// Shared people helpers: the identities a merge request may name.
//
// An assignee or a reviewer is always an IDENTITY the server's user
// registry knows (`users.list`), never free text -- plus the bootstrap
// identity (`NOA_API_TOKEN` itself), which is assignable although it is
// never a registry row. Every editor and filter that offers people builds
// its list through `assignableIdentities`, so the console and the server
// agree on what a request may name.

import type { UserRecord } from "@/bindings";

/** The bootstrap identity's name: an admin that `users.list` never lists. */
export const BOOTSTRAP_IDENTITY = "bootstrap";

/** The identities a request may name, in the order the editors offer them:
 *  the bootstrap identity first, then the registry's users (already sorted
 *  by name on the server). */
export function assignableIdentities(users: UserRecord[] | null | undefined): string[] {
  return [BOOTSTRAP_IDENTITY, ...(users ?? []).map((user) => user.name)];
}

/** The reviewer options for a request: every assignable identity EXCEPT the
 *  request's author -- the server refuses a self-review, so offering it
 *  would be a lie. */
export function reviewerIdentities(
  users: UserRecord[] | null | undefined,
  author: string,
): string[] {
  return assignableIdentities(users).filter((name) => name !== author);
}
