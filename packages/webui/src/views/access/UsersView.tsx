// Server accounts — the one admin-gated read in the console
// (`GET /api/v1/users` answers 403 to every other role) plus the two
// admin writes that keep an administrator off the REST lane: minting a
// token and deleting an account (`users.create` / `users.delete`).
//
// Anatomies, on purpose:
//
//  - the list rides the family list scaffold (HkAdminTablePage: header,
//    count, loading, empty, table). The CREATE action is the shell
//    header's solid, labelled button (usePageCreateAction); the dialog it
//    opens is this page's own (HkAdaptiveDialog), offering name + role,
//
//  - the SAME dialog is the ROTATE flow: a row's Rotate token opens it
//    with the name locked and the row's role preselected. The server's
//    create mints a token for a new name and ROTATES it for an existing
//    one, re-applying the given role — so a rotation with a different
//    role IS the role change (the row tooltip says so; there is no
//    separate change-role affordance to drift from it),
//
//  - every minted token is shown ONCE in a reveal dialog with a Copy
//    button and the one-time warning; closing it drops the token from
//    memory — never stored, never logged,
//
//  - Delete sits behind a confirm naming the user; the answer's cascade
//    counts (what the REST 204 drops) are reported afterwards,
//
//  - a FIRST-LOAD failure renders PageState, which turns the error KIND
//    into readable copy (a 403 reads "Not allowed"), and a 403 pauses the
//    lane (useForbiddenPause): no re-poll, lane out of the light. Readers
//    and operators never see the page's controls at all.

import { computed, defineComponent, onBeforeUnmount, ref } from "vue";

import {
  HkAdaptiveDialog,
  HkAdminTablePage,
  HkAlert,
  HkButton,
  HkInput,
  HkModal,
  HkPageHeader,
  HkSelect,
  HkTooltip,
  usePageCreateAction,
  type HkTooltipSlotProps,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { GatewayError } from "@/api/types";
import type { UserRecord } from "@/bindings";
import { PageState } from "@/components/PageState";
import { toGatewayError, useAsyncData, useErrorCopy, useForbiddenPause } from "@/composables/useAsyncData";
import { useRelativeTime, useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import "./users.scss";

/** The roles the server knows, in the order the dialog offers them; the
 *  least privileged first so a slip of the pointer grants nothing. */
const ROLES = ["reader", "operator", "admin"] as const;
type Role = (typeof ROLES)[number];

/** The one thing the reveal dialog holds: the token, for as long as it is
 *  on screen. Closing the dialog sets this back to null. */
interface Minted {
  name: string;
  token: string;
  /** `true` = a new account; `false` = the token was rotated. */
  created: boolean;
}

export default defineComponent({
  name: "UsersView",
  setup() {
    const { t } = useT();
    const relativeTime = useRelativeTime();
    const session = useSessionStore();
    // The page is admin-only by the server; the controls follow the same
    // verdict so a non-admin who lands here by URL sees nothing to press.
    const canManage = computed(() => session.identity?.role === "admin");
    // The signed-in admin's own row: rotating or deleting it ends THIS
    // console's session (the HTTP POST fallback re-auths per request), so
    // the dialog says so and a self-rotation holds the token reveal before
    // the list reload that would 401 us out.
    const selfName = computed(() => session.identity?.name ?? null);

    const forbidden = useForbiddenPause();
    // The reveal is open: pause the lane. After a SELF-rotation the old
    // token is already dead, so the 30-second poll would 401, forget the
    // token and unmount the reveal before the new token could be copied.
    // (The reveal holds the only copy; the list can wait until it closes.)
    const revealOpen = ref(false);

    const users = useAsyncData(forbidden.wrap(() => gateway.listUsers()), {
      poll: true,
      label: () => t("users.title"),
      pause: () => forbidden.pause() || revealOpen.value,
    });

    const columns = computed(() => [
      { key: "name", title: t("users.col.name"), width: "12rem" },
      { key: "role", title: t("users.col.role"), width: "9rem" },
      { key: "created", title: t("users.col.created"), width: "9rem" },
      // The column of controls is not there to be empty for a non-admin.
      ...(canManage.value ? [{ key: "actions", title: t("users.col.actions"), width: "15rem" }] : []),
    ]);

    const rows = computed(() =>
      (users.data.value ?? []).map((user) => ({
        name: user.name,
        role: user.role,
        createdUs: user.created_us,
      })),
    );

    const errorCopy = useErrorCopy(users.error, t);
    const errorText = computed(() =>
      users.error.value
        ? errorCopy.value.title + " — " + errorCopy.value.description
        : undefined,
    );

    // Hard failure = nothing ever loaded; anything else is a stale lane.
    const blocked = computed(() => users.error.value !== null && users.data.value === null);

    /** The role label comes from the table; a role the server may add
     *  later renders as its own name instead of a made-up i18n key. */
    function roleLabel(role: string): string {
      if (role === "admin" || role === "operator" || role === "reader") {
        return t("users.role." + role);
      }
      return role;
    }

    function find(name: string): UserRecord | null {
      return users.data.value?.find((user) => user.name === name) ?? null;
    }

    // ── create / rotate flow: one dialog, two readings ─────────────────
    // `rotating` names the row being rotated (null = a new account); the
    // name field is locked for a rotation and the role starts as the
    // row's, so leaving it alone is a pure token rotation and changing it
    // is the role change.
    const dialogOpen = ref(false);
    const rotating = ref<UserRecord | null>(null);
    const draftName = ref("");
    const draftRole = ref<Role>("reader");
    const saving = ref(false);
    const dialogError = ref<GatewayError | null>(null);
    const roleOptions = computed(() =>
      ROLES.map((role) => ({ value: role, label: t("users.role." + role) })),
    );
    const canSubmit = computed(() => draftName.value.trim().length > 0 && !saving.value);
    // A refusal carries the server's own message (the name rule, the
    // reserved bootstrap name): shown inline, and the dialog stays open.
    const dialogErrorText = computed(() => dialogError.value?.message || t("error.description"));

    function openCreate(): void {
      rotating.value = null;
      draftName.value = "";
      draftRole.value = "reader";
      dialogError.value = null;
      dialogOpen.value = true;
    }

    function openRotate(user: UserRecord): void {
      rotating.value = user;
      draftName.value = user.name;
      draftRole.value = user.role === "admin" || user.role === "operator" ? user.role : "reader";
      dialogError.value = null;
      dialogOpen.value = true;
    }

    function closeDialog(): void {
      if (saving.value) return;
      dialogOpen.value = false;
    }

    // ── the token reveal: shown once, dropped on close ─────────────────
    const minted = ref<Minted | null>(null);
    const copied = ref(false);
    let copyTimer: number | undefined;

    let reloadAfterReveal = false;

    function closeReveal(): void {
      // The token leaves memory with the dialog: nothing keeps it, the
      // list has only the public row, and no store ever saw it.
      minted.value = null;
      revealOpen.value = false;
      copied.value = false;
      if (reloadAfterReveal) {
        reloadAfterReveal = false;
        void users.reload();
      }
    }

    async function copyToken(): Promise<void> {
      const token = minted.value?.token;
      if (!token) return;
      try {
        await navigator.clipboard.writeText(token);
        copied.value = true;
        if (copyTimer !== undefined) window.clearTimeout(copyTimer);
        copyTimer = window.setTimeout(() => {
          copied.value = false;
          copyTimer = undefined;
        }, 2000);
      } catch {
        // Clipboard blocked (insecure context / permission): the button
        // keeps its normal label, so the failure is visible, not silent.
      }
    }

    onBeforeUnmount(() => {
      if (copyTimer !== undefined) window.clearTimeout(copyTimer);
    });

    async function submit(): Promise<void> {
      if (!canSubmit.value) return;
      saving.value = true;
      dialogError.value = null;
      let result: Awaited<ReturnType<typeof gateway.createUser>> | null = null;
      try {
        result = await gateway.createUser({ name: draftName.value.trim(), role: draftRole.value });
      } catch (caught) {
        dialogError.value = toGatewayError(caught);
      } finally {
        saving.value = false;
      }
      // A failed create keeps the dialog open with the server's message.
      if (!result) return;
      dialogOpen.value = false;
      minted.value = {
        name: result.user.name,
        token: result.token,
        created: result.created,
      };
      if (result.user.name === selfName.value) {
        // Own account just minted (a self-rotation or a self-create):
        // reloading the list now would 401 the dead-self token and unmount
        // the reveal that holds the only copy of the new token. The poll
        // is paused while the reveal is open (revealOpen), and the reload
        // waits for the reveal to close.
        revealOpen.value = true;
        reloadAfterReveal = true;
      } else {
        // Another account: issue the reload FIRST, then open the reveal --
        // the lane refuses a reload() while paused, so the order matters.
        void users.reload();
        revealOpen.value = true;
      }
    }

    usePageCreateAction({
      label: () => t("users.create"),
      onCreate: openCreate,
      disabled: () => saving.value,
      visible: () => canManage.value,
    });

    function renderFormDialog() {
      const isRotation = rotating.value !== null;
      // The target is the signed-in admin's own account: either the row
      // being rotated IS it, or the typed name (a create) is its own name.
      const selfTarget = rotating.value !== null && rotating.value.name === selfName.value;
      const submitLabel = saving.value
        ? isRotation
          ? t("users.rotate.saving")
          : t("users.create.saving")
        : isRotation
          ? t("users.rotate.submit")
          : t("users.create.submit");
      return (
        <HkAdaptiveDialog
          modelValue={dialogOpen.value}
          onUpdate:modelValue={(open: boolean) => {
            if (open) dialogOpen.value = true;
            else closeDialog();
          }}
          title={isRotation ? t("users.rotate.title") : t("users.create.title")}
          width="30rem"
        >
          {{
            default: () => (
              <form
                class="noa-user-form"
                onSubmit={(event: Event) => {
                  event.preventDefault();
                  void submit();
                }}
              >
                {isRotation ? (
                  <HkAlert variant="warning" message={t("users.rotate.warning", { name: draftName.value })} />
                ) : null}
                {selfTarget || draftName.value.trim() === selfName.value ? (
                  <HkAlert variant="error" message={t("users.rotate.self")} />
                ) : null}
                <HkInput
                  modelValue={draftName.value}
                  onUpdate:modelValue={(value: string) => {
                    draftName.value = value;
                  }}
                  label={t("users.field.name")}
                  placeholder={t("users.field.namePlaceholder")}
                  disabled={isRotation || saving.value}
                  required
                />
                <HkSelect
                  modelValue={draftRole.value}
                  onUpdate:modelValue={(value: string) => {
                    draftRole.value = value === "admin" || value === "operator" ? value : "reader";
                  }}
                  label={t("users.field.role")}
                  options={roleOptions.value}
                  disabled={saving.value}
                />
                {dialogError.value ? <HkAlert variant="error" message={dialogErrorText.value} /> : null}
              </form>
            ),
            footer: () => (
              <div class="noa-user-dialog-footer">
                <HkButton variant="secondary" size="sm" disabled={saving.value} onClick={closeDialog}>
                  {t("common.cancel")}
                </HkButton>
                <HkButton
                  variant="primary"
                  size="sm"
                  loading={saving.value}
                  disabled={!canSubmit.value}
                  onClick={() => void submit()}
                >
                  {submitLabel}
                </HkButton>
              </div>
            ),
          }}
        </HkAdaptiveDialog>
      );
    }

    function renderReveal() {
      const current = minted.value;
      return (
        <HkAdaptiveDialog
          modelValue={current !== null}
          onUpdate:modelValue={(open: boolean) => {
            if (!open) closeReveal();
          }}
          title={t("users.token.title", { name: current?.name ?? "" })}
          width="32rem"
        >
          {{
            default: () => (
              <div class="noa-stack">
                <HkAlert
                  variant="warning"
                  message={current?.created ? t("users.token.created") : t("users.token.rotated")}
                />
                <code class="noa-mono noa-user-token">{current?.token ?? ""}</code>
              </div>
            ),
            footer: () => (
              <div class="noa-user-dialog-footer">
                <HkButton
                  size="sm"
                  variant="secondary"
                  icon="Copy"
                  label={copied.value ? t("common.copied") : t("common.copy")}
                  onClick={() => void copyToken()}
                />
                <HkButton variant="primary" size="sm" onClick={closeReveal}>
                  {t("common.close")}
                </HkButton>
              </div>
            ),
          }}
        </HkAdaptiveDialog>
      );
    }

    // ── delete flow: a confirm naming the user; the counts after ──────
    const deleteOpen = ref(false);
    const deleteTarget = ref<UserRecord | null>(null);
    const deleting = ref(false);
    const deleteError = ref<GatewayError | null>(null);
    const notice = ref("");

    function openDelete(user: UserRecord): void {
      deleteError.value = null;
      deleteTarget.value = user;
      deleteOpen.value = true;
    }

    function closeDelete(): void {
      if (deleting.value) return;
      deleteOpen.value = false;
    }

    async function confirmDelete(): Promise<void> {
      const target = deleteTarget.value;
      if (!target || deleting.value) return;
      deleting.value = true;
      deleteError.value = null;
      notice.value = "";
      try {
        const result = await gateway.deleteUser(target.name);
        deleteOpen.value = false;
        // The server says what the cascade cleared; say so when anything
        // was -- the counts from the answer, never a guess.
        const cleared = result.cleared;
        if (cleared.assignee + cleared.reviewers + cleared.verdicts + cleared.comments > 0) {
          notice.value = t("users.delete.cleared", {
            name: target.name,
            assignee: cleared.assignee,
            reviewers: cleared.reviewers,
            verdicts: cleared.verdicts,
            comments: cleared.comments,
          });
        }
        await users.reload();
      } catch (caught) {
        deleteError.value = toGatewayError(caught);
      } finally {
        deleting.value = false;
      }
    }

    function renderDeleteModal() {
      const target = deleteTarget.value;
      return (
        <HkModal
          modelValue={deleteOpen.value}
          onUpdate:modelValue={(open: boolean) => {
            if (open) deleteOpen.value = true;
            else closeDelete();
          }}
          title={t("users.delete.title")}
          width="30rem"
        >
          {{
            default: () => (
              <div class="noa-stack">
                {deleteError.value ? <HkAlert variant="error" message={deleteError.value.message || t("error.description")} /> : null}
                <p>{t("users.delete.confirm", { name: target?.name ?? "" })}</p>
                {target && target.name === selfName.value ? (
                  <HkAlert variant="error" message={t("users.delete.self")} />
                ) : null}
              </div>
            ),
            footer: () => (
              <div class="noa-user-dialog-footer">
                <HkButton variant="secondary" size="sm" disabled={deleting.value} onClick={closeDelete}>
                  {t("common.cancel")}
                </HkButton>
                <HkButton
                  variant="danger"
                  size="sm"
                  loading={deleting.value}
                  disabled={deleting.value || !target}
                  onClick={() => void confirmDelete()}
                >
                  {deleting.value ? t("users.delete.deleting") : t("users.delete")}
                </HkButton>
              </div>
            ),
          }}
        </HkModal>
      );
    }

    return () => {
      if (blocked.value) {
        return (
          <div class="noa-page">
            <HkPageHeader title={t("users.title")} subtitle={t("users.subtitle")} />
            <PageState error={users.error.value} onRetry={() => void users.reload()} />
          </div>
        );
      }

      return (
        <div class="noa-page">
          {notice.value ? <HkAlert variant="info" message={notice.value} /> : null}
          <HkAdminTablePage
            title={t("users.title")}
            subtitle={t("users.subtitle")}
            loading={users.loading.value && users.data.value === null}
            staleError={errorText.value}
            rows={rows.value}
            columns={columns.value}
            rowKey="name"
            emptyTitle={t("users.empty.title")}
            emptyDescription={t("users.empty.description")}
            v-slots={{
              "cell-role": ({ row }: { row: Record<string, unknown> }) =>
                roleLabel(String(row["role"] ?? "")),
              "cell-created": ({ row }: { row: Record<string, unknown> }) => {
                const createdUs = Number(row["createdUs"] ?? 0);
                return createdUs > 0 ? relativeTime(createdUs / 1000) : "—";
              },
              "cell-actions": ({ row }: { row: Record<string, unknown> }) => {
                const user = find(String(row["name"] ?? ""));
                if (!user || !canManage.value) return null;
                return (
                  <div class="noa-user-actions">
                    // The tooltip is where the role rule lives: a
                    // rotation re-applies the role picked in the dialog.
                    <HkTooltip text={t("users.rotate.hint")}>
                      {(tip: HkTooltipSlotProps) => (
                        <HkButton
                          variant="ghost"
                          size="sm"
                          disabled={saving.value}
                          aria-describedby={tip.visible ? tip.popupId : undefined}
                          onClick={() => openRotate(user)}
                        >
                          {t("users.rotate")}
                        </HkButton>
                      )}
                    </HkTooltip>
                    <HkButton
                      variant="ghost"
                      size="sm"
                      disabled={deleting.value}
                      onClick={() => openDelete(user)}
                    >
                      {t("users.delete")}
                    </HkButton>
                  </div>
                );
              },
            }}
          />
          {canManage.value ? (
            <>
              {renderFormDialog()}
              {renderReveal()}
              {renderDeleteModal()}
            </>
          ) : null}
        </div>
      );
    };
  },
});
