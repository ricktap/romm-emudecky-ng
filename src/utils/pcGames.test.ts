import { describe, it, expect, beforeEach, vi } from "vitest";
import { finishPcGame } from "./pcGames";
import * as backend from "../api/backend";

const save = vi.fn().mockResolvedValue(undefined);
const addApps = vi.fn();

function stubSteam(opts: { overview?: unknown; existing?: boolean } = {}) {
  const collection = { displayName: "itch", AsDragDropCollection: () => ({ AddApps: addApps }), Save: save };
  vi.stubGlobal("collectionStore", {
    userCollections: opts.existing ? [collection] : [],
    NewUnsavedCollection: vi.fn(() => collection),
  });
  vi.stubGlobal("appStore", { GetAppOverviewByAppID: vi.fn(() => ("overview" in opts ? opts.overview : { appid: 9 })) });
  const setConfig = vi.fn();
  vi.stubGlobal("SteamClient", { Input: { SetSelectedConfigForApp: setConfig } });
  return { setConfig, collectionStore: globalThis.collectionStore };
}

describe("finishPcGame", () => {
  beforeEach(() => {
    save.mockClear();
    addApps.mockClear();
    vi.mocked(backend.finishPcInstall).mockReset();
  });

  it("does nothing for a game that is not a PC game", async () => {
    const { setConfig } = stubSteam();
    vi.mocked(backend.finishPcInstall).mockResolvedValue({ success: true, pc: false });
    await finishPcGame(1, 9);
    expect(setConfig).not.toHaveBeenCalled();
    expect(save).not.toHaveBeenCalled();
  });

  it("adds the tile to the collection and attaches the layout on the Deck pad", async () => {
    const { setConfig } = stubSteam({ existing: true });
    vi.mocked(backend.finishPcInstall).mockResolvedValue({
      success: true,
      pc: true,
      collection: "itch",
      layout: { key: "project possible", config_url: "usercloud://project possible/controller_neptune" },
    });
    await finishPcGame(1, 9);
    expect(addApps).toHaveBeenCalledWith([{ appid: 9 }]);
    expect(save).toHaveBeenCalled();
    expect(setConfig).toHaveBeenCalledWith(9, 15, "usercloud://project possible/controller_neptune", false, 1);
  });

  it("creates the collection when it does not exist yet", async () => {
    const { collectionStore } = stubSteam({ existing: false });
    vi.mocked(backend.finishPcInstall).mockResolvedValue({ success: true, pc: true, collection: "itch", layout: null });
    await finishPcGame(1, 9);
    expect(collectionStore.NewUnsavedCollection).toHaveBeenCalledWith("itch", undefined, []);
    expect(save).toHaveBeenCalled();
  });

  it("skips the collection without a Steam overview and the layout without a template, and logs a failing layout call", async () => {
    const logErrorSpy = vi.spyOn(backend, "logError").mockImplementation(() => {});
    const { setConfig } = stubSteam({ overview: null });
    vi.mocked(backend.finishPcInstall).mockResolvedValue({ success: true, pc: true, collection: "itch", layout: null });
    await finishPcGame(1, 9);
    expect(save).not.toHaveBeenCalled();
    expect(setConfig).not.toHaveBeenCalled();
    setConfig.mockImplementation(() => {
      throw new Error("steam says no");
    });
    vi.mocked(backend.finishPcInstall).mockResolvedValue({
      success: true,
      pc: true,
      layout: { key: "k", config_url: "usercloud://k/controller_neptune" },
    });
    await finishPcGame(1, 9);
    expect(logErrorSpy).toHaveBeenCalledWith(expect.stringContaining("could not attach the controller layout"));
  });
});
