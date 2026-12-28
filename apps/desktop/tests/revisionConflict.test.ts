import { afterEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { mount } from "@vue/test-utils";
import { setIpcTransport } from "@/services/ipc";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import EditConflictDialog from "@/components/EditConflictDialog.vue";
import type { EditConflict, SegmentRow } from "@/types/protocol";
import { MockTransport } from "./support/MockTransport";
import {
  SESSION_ID,
  makeRevision,
  makeSegment,
  makeSession,
  makeSnapshot,
} from "./support/fixtures";

function setup(): {
  transport: MockTransport;
  history: ReturnType<typeof useHistoryStore>;
} {
  localStorage.clear();
  const pinia = createPinia();
  setActivePinia(pinia);
  const transport = new MockTransport();
  setIpcTransport(transport);
  useAppStore().clientId = "client-1";
  const history = useHistoryStore();
  return { transport, history };
}

async function loadOneSegment(
  transport: MockTransport,
  history: ReturnType<typeof useHistoryStore>,
): Promise<SegmentRow> {
  const segment = makeSegment({
    segment_id: "seg-1",
    selected_rev: 1,
    selection_seq: "2",
    text: "原版字幕",
    revision_count: 1,
  });
  transport.snapshotQueue.push(
    makeSnapshot({
      session: makeSession({ last_seq: "10" }),
      last_seq: "10",
      segments: [segment],
    }),
  );
  await history.selectSession(SESSION_ID);
  return { ...segment };
}

const conflictFixture: EditConflict = {
  session_id: SESSION_ID,
  segment_id: "seg-1",
  current_rev: 2,
  current_text: "别处更新后的最新版本",
  selection_seq: "12",
};

afterEach(() => {
  setIpcTransport(null);
  localStorage.clear();
});

describe("segment edit conflict flow", () => {
  it("preserves the user's draft and renders side-by-side comparison", async () => {
    const { transport, history } = setup();
    const segment = await loadOneSegment(transport, history);
    transport.editSegmentImpl = async () => ({
      outcome: "conflict",
      conflict: { ...conflictFixture },
    });

    const outcome = await history.editSegment(segment, "我的草稿内容");
    expect(outcome!.outcome).toBe("conflict");
    const draft = history.editDraft;
    expect(draft).not.toBeNull();
    if (!draft) throw new Error("expected draft to be preserved");
    expect(draft.text).toBe("我的草稿内容");
    expect(draft.segment.segment_id).toBe("seg-1");
    expect(draft.conflict).toEqual({ ...conflictFixture, baseRev: 1 });
    // Conflict must not silently overwrite the list segment until the user decides.
    expect(history.segments[0].text).toBe("原版字幕");

    const wrapper = mount(EditConflictDialog, {
      props: { draft, saving: false },
    });
    expect(wrapper.find(".modal-title").text()).toContain("该段落已在别处更新");
    const columns = wrapper.findAll(".conflict-col");
    expect(columns).toHaveLength(2);
    expect(columns[0].text()).toContain("我的草稿");
    expect(columns[0].text()).toContain("我的草稿内容");
    expect(columns[1].text()).toContain("最新版本");
    expect(columns[1].text()).toContain("别处更新后的最新版本");
    expect(columns[1].text()).toContain("修订 #2");

    const buttons = wrapper.findAll("button");
    const saveLatest = buttons.find((b) => b.text().includes("基于最新版重新保存"));
    const adoptLatest = buttons.find((b) => b.text().includes("放弃草稿采用最新版"));
    const dismiss = buttons.find((b) => b.text().includes("暂不处理"));
    expect(saveLatest).toBeTruthy();
    expect(adoptLatest).toBeTruthy();
    expect(dismiss).toBeTruthy();

    await saveLatest!.trigger("click");
    expect(wrapper.emitted("save-from-latest")).toHaveLength(1);
    await adoptLatest!.trigger("click");
    expect(wrapper.emitted("adopt-latest")).toHaveLength(1);
    await dismiss!.trigger("click");
    expect(wrapper.emitted("dismiss")).toHaveLength(1);
    wrapper.unmount();
  });

  it("re-saves the preserved draft based on the latest revision", async () => {
    const { transport, history } = setup();
    const segment = await loadOneSegment(transport, history);
    let calls = 0;
    transport.editSegmentImpl = async (req) => {
      calls += 1;
      if (calls === 1) {
        return { outcome: "conflict", conflict: { ...conflictFixture } };
      }
      return {
        outcome: "updated",
        segment: {
          ...segment,
          selected_rev: 3,
          selection_seq: "13",
          text: req.text,
          revision_count: 3,
        },
        revision: makeRevision({
          rev: 3,
          kind: "manual",
          text: req.text,
          base_rev: 2,
          created_seq: "13",
        }),
        last_seq: "13",
      };
    };

    await history.editSegment(segment, "我的草稿内容");
    expect(history.editDraft).not.toBeNull();

    const saved = await history.saveEditFromLatest();
    expect(saved?.outcome).toBe("updated");
    expect(transport.editSegmentRequests).toHaveLength(2);
    expect(transport.editSegmentRequests[1]).toMatchObject({
      session_id: SESSION_ID,
      segment_id: "seg-1",
      base_rev: 2,
      expected_selection_seq: "12",
      text: "我的草稿内容",
    });
    expect(history.editDraft).toBeNull();
    expect(history.segments[0]).toMatchObject({
      text: "我的草稿内容",
      selected_rev: 3,
      selection_seq: "13",
      revision_count: 3,
    });
    expect(history.detailLastSeq).toBe(13n);
  });

  it("adopts the latest version and discards the conflicting draft", async () => {
    const { transport, history } = setup();
    const segment = await loadOneSegment(transport, history);
    transport.editSegmentImpl = async () => ({
      outcome: "conflict",
      conflict: { ...conflictFixture },
    });

    await history.editSegment(segment, "将被放弃的草稿");
    expect(history.editDraft?.text).toBe("将被放弃的草稿");

    history.adoptLatestEdit();
    expect(history.editDraft).toBeNull();
    expect(history.segments[0]).toMatchObject({
      text: "别处更新后的最新版本",
      selected_rev: 2,
      selection_seq: "12",
      revision_count: 2,
    });
    // Adopting latest does not create a new backend edit call.
    expect(transport.editSegmentRequests).toHaveLength(1);
  });
});
