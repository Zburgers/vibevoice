import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { HistoryView } from "./HistoryView";
import type { HistoryItem, InsertionOutcome } from "../types";

afterEach(cleanup);

const entry = (index: number, outcome: InsertionOutcome = "inserted"): HistoryItem => ({
  id: `h${index}`, created_at: new Date(2026, 11, 20, 12, 0, -index).toISOString(), raw_transcript: `um entry ${index}`, final_transcript: `Entry ${index}.`,
  duration_ms: 4200, insert_status: outcome, error: null,
  insertion_report: { outcome, copy_status: "", paste_status: "", clipboard_restored: false, error: outcome === "failed" ? "wtype failed" : null },
});

function show(history: HistoryItem[], enabled = true) {
  const callbacks = {
    onEnable: vi.fn(), onClear: vi.fn(), onExport: vi.fn(), onCopy: vi.fn(), onPaste: vi.fn(), onDelete: vi.fn(),
    onEdit: vi.fn().mockResolvedValue(true), onRewrite: vi.fn().mockResolvedValue(true),
  };
  render(<HistoryView history={history} enabled={enabled} busy={false} defaultMode="clean" {...callbacks} />);
  return callbacks;
}
const click = (name: string | RegExp) => fireEvent.click(screen.getByRole("button", { name }));

describe("history", () => {
  it("says what happened to each dictation", () => {
    show([entry(1), entry(2, "copied_only"), entry(3, "failed"), entry(4, "cancelled")]);
    expect(screen.getAllByRole("listitem").map((row) => within(row).getByText(/^(Pasted|Copied|Not pasted|Only saved)$/).textContent))
      .toEqual(["Pasted", "Copied", "Not pasted", "Only saved"]);
  });
  it("opens in place, compares with the original, copies and pastes again", () => {
    const callbacks = show([entry(1, "failed")]);
    click(/Entry 1/);
    expect(screen.queryByText("um entry 1")).not.toBeInTheDocument();
    click("Show original");
    expect(screen.getByText("um entry 1")).toBeVisible();
    expect(screen.getByText("wtype failed")).toBeInTheDocument();
    click("Copy");
    click("Paste again");
    expect(callbacks.onCopy).toHaveBeenCalledWith("Entry 1.");
    expect(callbacks.onPaste).toHaveBeenCalledWith("Entry 1.");
  });
  it("edits in place and keeps the draft when saving fails", async () => {
    const callbacks = show([entry(1)]);
    callbacks.onEdit.mockResolvedValueOnce(false);
    click(/Entry 1/);
    click("Edit");
    fireEvent.change(screen.getByRole("textbox", { name: "Edit text" }), { target: { value: "Better words." } });
    click("Save");
    await waitFor(() => expect(callbacks.onEdit).toHaveBeenCalledWith("h1", "Better words."));
    await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).toBeEnabled());
    expect(screen.getByRole("textbox", { name: "Edit text" })).toHaveValue("Better words.");
    click("Save");
    await waitFor(() => expect(screen.queryByRole("textbox", { name: "Edit text" })).not.toBeInTheDocument());
  });
  it("rewrites in another style", async () => {
    const callbacks = show([entry(1)]);
    click(/Entry 1/);
    fireEvent.change(screen.getByRole("combobox", { name: /Rewrite as/ }), { target: { value: "terminal" } });
    click("Rewrite");
    await waitFor(() => expect(callbacks.onRewrite).toHaveBeenCalledWith("h1", "terminal"));
  });
  it("asks before deleting one or all", () => {
    const callbacks = show([entry(1), entry(2)]);
    click("Delete all");
    expect(callbacks.onClear).not.toHaveBeenCalled();
    click("Keep");
    click("Delete all");
    fireEvent.click(within(screen.getByRole("group", { name: "Delete all 2?" })).getByRole("button", { name: "Delete all" }));
    expect(callbacks.onClear).toHaveBeenCalledOnce();
  });
  it("searches all 1000 entries but only draws the first page", async () => {
    show(Array.from({ length: 1000 }, (_, index) => entry(index)));
    expect(screen.getAllByRole("listitem")).toHaveLength(50);
    click("Show more");
    expect(screen.getAllByRole("listitem")).toHaveLength(100);
    fireEvent.change(screen.getByRole("searchbox", { name: "Search history" }), { target: { value: "ENTRY 987" } });
    await waitFor(() => expect(screen.getAllByRole("listitem")).toHaveLength(1));
    expect(screen.getByRole("status")).toHaveTextContent("1 found");
  });
  it("offers to turn history on when it is off", () => {
    const callbacks = show([], false);
    click("Turn on history");
    expect(callbacks.onEnable).toHaveBeenCalledOnce();
  });
});
