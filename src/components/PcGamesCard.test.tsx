import { describe, it, expect, beforeEach, vi } from "vitest";
import { render, fireEvent, act } from "@testing-library/react";
import { PcGamesCard } from "./PcGamesCard";
import * as backend from "../api/backend";
import type { PcInstallDrives } from "../types";

const flush = () =>
  act(async () => {
    for (let i = 0; i < 6; i++) await Promise.resolve();
  });

function drives(overrides: Partial<PcInstallDrives> = {}): PcInstallDrives {
  return {
    success: true,
    drives: [
      { path: "/home/deck", label: "Internal storage", kind: "internal", free_bytes: 50e9, install_root: "/home/deck/Games" },
      { path: "/run/media/deck/SD", label: "SD card / drive: SD", kind: "external", free_bytes: 200e9, install_root: "/run/media/deck/SD/Games" },
    ],
    selected: null,
    selected_available: false,
    ...overrides,
  };
}

async function renderCard() {
  const view = render(<PcGamesCard />);
  await flush();
  return view;
}

describe("PcGamesCard", () => {
  beforeEach(() => {
    vi.mocked(backend.getPcInstallDrives).mockReset().mockResolvedValue(drives());
    vi.mocked(backend.setPcInstallDrive).mockReset().mockResolvedValue({ success: true, message: "" });
  });

  it("shows nothing until the backend answered", async () => {
    vi.mocked(backend.getPcInstallDrives).mockResolvedValue(undefined as never);
    const { queryByTestId } = await renderCard();
    expect(queryByTestId("pc-games-card")).toBeNull();
  });

  it("starts at 'Not chosen' and saves the next drive when pressed", async () => {
    const { getByTestId } = await renderCard();
    const choice = getByTestId("choice-PC install drive");
    expect(choice.textContent).toBe("Not chosen");
    vi.mocked(backend.getPcInstallDrives).mockResolvedValue(drives({ selected: "/home/deck", selected_available: true }));
    fireEvent.click(choice);
    await flush();
    expect(backend.setPcInstallDrive).toHaveBeenCalledWith("/home/deck");
    expect(getByTestId("choice-PC install drive").textContent).toContain("Internal storage");
    expect(getByTestId("choice-PC install drive").textContent).toContain("free");
    expect(getByTestId("pc-games-card").textContent).toContain("PC games will be installed on this drive");
  });

  it("says so when the chosen drive is not connected", async () => {
    vi.mocked(backend.getPcInstallDrives).mockResolvedValue(drives({ selected: "/run/media/deck/GONE", selected_available: false }));
    const { getByTestId } = await renderCard();
    expect(getByTestId("choice-PC install drive").textContent).toBe("Chosen drive is not connected");
    expect(getByTestId("pc-games-card").textContent).toContain("Drive not connected");
  });

  it("shows the refusal and keeps the old choice when saving fails", async () => {
    vi.mocked(backend.setPcInstallDrive).mockResolvedValue({ success: false, message: "That drive is not mounted" });
    const { getByTestId } = await renderCard();
    fireEvent.click(getByTestId("choice-PC install drive"));
    await flush();
    expect(getByTestId("pc-games-card").textContent).toContain("That drive is not mounted");
    expect(getByTestId("choice-PC install drive").textContent).toBe("Not chosen");
  });

  it("shows an error note when the call throws", async () => {
    vi.mocked(backend.setPcInstallDrive).mockRejectedValue(new Error("boom"));
    const { getByTestId } = await renderCard();
    fireEvent.click(getByTestId("choice-PC install drive"));
    await flush();
    expect(getByTestId("pc-games-card").textContent).toContain("Could not save the drive");
  });
});
