import { afterEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { setIpcTransport } from "@/services/ipc";
import { makeAppError } from "@/services/errors";
import { useAppStore } from "@/stores/app";
import { useSessionStore } from "@/stores/session";
import ConfirmOverwriteDialog from "@/components/ConfirmOverwriteDialog.vue";
import type { ExportReceipt, PathGrant } from "@/types/protocol";
import { MockTransport } from "./support/MockTransport";
import { SESSION_ID, makeSession, makeSnapshot } from "./support/fixtures";

async function setup(): Promise<{
  pinia: ReturnType<typeof createPinia>;
  transport: MockTransport;
  app: ReturnType<typeof useAppStore>;
  session: ReturnType<typeof useSessionStore>;
}> {
  localStorage.clear();
  const pinia = createPinia();
  setActivePinia(pinia);
  const transport = new MockTransport();
  setIpcTransport(transport);
  const app = useAppStore();
  app.clientId = "client-1";
  const session = useSessionStore();
  transport.snapshotQueue.push(
    makeSnapshot({
      session: makeSession({ last_seq: "20", segment_count: 2 }),
      last_seq: "20",
    }),
  );
  await session.attach(SESSION_ID);
  return { pinia, transport, app, session };
}

afterEach(() => {
  setIpcTransport(null);
  localStorage.clear();
});

describe("export overwrite confirmation", () => {
  it("sets pending overwrite on export_target_exists and reuses the same grant when confirmed", async () => {
    const { transport, app, session } = await setup();
    const grant: PathGrant = {
      grant_id: "grant-1",
      display_name: "测试会话.md",
      exists: true,
    };
    transport.exportTargetQueue.push(grant);
    transport.exportSessionImpl = async (req) => {
      if (!req.overwrite_confirmed) {
        throw makeAppError("export_target_exists", "export", "目标文件已存在");
      }
      return {
        path: "C:\\exports\\测试会话.md",
        format: req.format,
        last_seq: req.expected_last_seq ?? "0",
        segment_count: 2,
      };
    };

    const outcome = await session.exportSession(SESSION_ID, "markdown", {
      title: "测试会话",
      expectedLastSeq: "20",
    });

    expect(outcome).toEqual({ status: "needs_overwrite", grant });
    expect(session.pendingOverwrite).toMatchObject({
      kind: "session",
      format: "markdown",
      grant,
      sessionId: SESSION_ID,
      expectedLastSeq: "20",
      title: "测试会话",
    });
    expect(transport.pickExportTargetRequests).toEqual([
      { format: "markdown", default_name: "测试会话.md" },
    ]);
    expect(transport.exportSessionRequests).toEqual([
      {
        session_id: SESSION_ID,
        format: "markdown",
        grant_id: "grant-1",
        expected_last_seq: "20",
        overwrite_confirmed: false,
      },
    ]);

    const receipt: ExportReceipt = await session.confirmOverwrite();
    expect(receipt.path).toBe("C:\\exports\\测试会话.md");
    expect(transport.pickExportTargetRequests).toHaveLength(1);
    expect(transport.exportSessionRequests).toHaveLength(2);
    expect(transport.exportSessionRequests[1]).toEqual({
      session_id: SESSION_ID,
      format: "markdown",
      grant_id: "grant-1",
      expected_last_seq: "20",
      overwrite_confirmed: true,
    });
    expect(session.pendingOverwrite).toBeNull();
    expect(session.lastError).toBeNull();
    expect(app.toasts.at(-1)).toMatchObject({
      kind: "success",
      message: "已导出到 C:\\exports\\测试会话.md",
    });
  });

  it("renders the overwrite confirmation dialog and completes overwrite on click", async () => {
    const { pinia, transport, session } = await setup();
    const grant: PathGrant = {
      grant_id: "grant-dialog",
      display_name: "会议记录.md",
      exists: true,
    };
    transport.exportTargetQueue.push(grant);
    transport.exportSessionImpl = async (req) => {
      if (!req.overwrite_confirmed) {
        throw makeAppError("export_target_exists", "export", "目标文件已存在");
      }
      return {
        path: "C:\\exports\\会议记录.md",
        format: req.format,
        last_seq: req.expected_last_seq ?? "0",
        segment_count: 1,
      };
    };

    await session.exportSession(SESSION_ID, "markdown", {
      title: "会议记录",
      expectedLastSeq: "20",
    });
    expect(session.pendingOverwrite).not.toBeNull();

    const wrapper = mount(ConfirmOverwriteDialog, {
      global: { plugins: [pinia] },
    });
    expect(wrapper.find(".modal-title").text()).toBe("「会议记录.md」已存在，覆盖后无法恢复原文件。");
    expect(wrapper.text()).toContain("会议记录.md");
    expect(wrapper.text()).toContain("导出基准序号：20");

    const cancelFirst = wrapper.findAll("button").find((b) => b.text() === "取消");
    expect(cancelFirst).toBeTruthy();
    // Do not click cancel: confirm overwrite through the dialog.
    const confirmButton = wrapper.findAll("button").find((b) => b.text().includes("覆盖文件"));
    expect(confirmButton).toBeTruthy();
    await confirmButton!.trigger("click");
    await flushPromises();

    expect(session.pendingOverwrite).toBeNull();
    expect(transport.exportSessionRequests).toHaveLength(2);
    expect(transport.exportSessionRequests[1]).toEqual({
      session_id: SESSION_ID,
      format: "markdown",
      grant_id: "grant-dialog",
      expected_last_seq: "20",
      overwrite_confirmed: true,
    });
    expect(wrapper.find(".modal").exists()).toBe(false);
    wrapper.unmount();
  });

  it("cancelling overwrite clears pending state without exporting", async () => {
    const { transport, session } = await setup();
    const grant: PathGrant = {
      grant_id: "grant-cancel",
      display_name: "测试会话.txt",
      exists: true,
    };
    transport.exportTargetQueue.push(grant);
    transport.exportSessionImpl = async () => {
      throw makeAppError("export_target_exists", "export", "目标文件已存在");
    };

    const outcome = await session.exportSession(SESSION_ID, "txt", {
      title: "测试会话",
      expectedLastSeq: "20",
    });
    expect(outcome.status).toBe("needs_overwrite");
    session.cancelOverwrite();
    expect(session.pendingOverwrite).toBeNull();
    expect(transport.exportSessionRequests).toHaveLength(1);
    expect(transport.pickExportTargetRequests).toHaveLength(1);
  });

  it("applies the same overwrite flow to exporting unsaved captions", async () => {
    const { transport, session } = await setup();
    const grant: PathGrant = {
      grant_id: "grant-unsaved",
      display_name: "未保存转写.txt",
      exists: true,
    };
    transport.exportTargetQueue.push(grant);
    transport.exportUnsavedImpl = async (req) => {
      if (!req.overwrite_confirmed) {
        throw makeAppError("export_target_exists", "export", "目标文件已存在");
      }
      return {
        path: "C:\\exports\\未保存转写.txt",
        format: "txt",
        last_seq: "0",
        segment_count: 3,
      };
    };

    const outcome = await session.exportUnsaved();
    expect(outcome).toEqual({ status: "needs_overwrite", grant });
    expect(session.pendingOverwrite).toMatchObject({
      kind: "unsaved",
      format: "txt",
      grant,
      sessionId: null,
      expectedLastSeq: null,
    });
    expect(transport.pickExportTargetRequests).toEqual([
      { format: "txt", default_name: "未保存转写.txt" },
    ]);

    await session.confirmOverwrite();
    expect(transport.exportUnsavedRequests).toEqual([
      { grant_id: "grant-unsaved", overwrite_confirmed: false },
      { grant_id: "grant-unsaved", overwrite_confirmed: true },
    ]);
    expect(session.pendingOverwrite).toBeNull();
  });
});
