import { useEffect, useState, FC } from "react";
import { getPcInstallDrives, setPcInstallDrive } from "../api/backend";
import type { PcInstallDrives } from "../types";
import { formatBytes } from "../utils/formatters";
import { detach } from "../utils/detach";
import { RmCard, RmChoice, RmRow, RmValueRow } from "./rm";

/** Which drive PC games (Windows / Linux builds from RomM) are installed on. No choice means no PC install. */
export const PcGamesCard: FC = () => {
  const [info, setInfo] = useState<PcInstallDrives | null>(null);
  const [note, setNote] = useState("");

  useEffect(() => {
    getPcInstallDrives()
      .then((r) => r?.success && setInfo(r))
      .catch(() => undefined);
  }, []);

  if (!info) return null;

  const choose = async (path: string) => {
    setNote("");
    try {
      const result = await setPcInstallDrive(path);
      if (!result?.success) {
        setNote(result?.message || "Could not save the drive");
        return;
      }
      const fresh = await getPcInstallDrives();
      if (fresh?.success) setInfo(fresh);
      setNote(path ? "PC games will be installed on this drive" : "No drive chosen: PC games cannot be installed");
    } catch {
      setNote("Could not save the drive");
    }
  };

  const options = [
    { data: "", label: "Not chosen" },
    ...info.drives.map((d) => ({
      data: d.path,
      label: `${d.label}${d.free_bytes == null ? "" : ` (${formatBytes(d.free_bytes)} free)`}`,
    })),
  ];
  // A choice whose drive is not mounted keeps its own option, so the row says what is wrong instead of "Not chosen".
  if (info.selected && !info.drives.some((d) => d.path === info.selected)) {
    options.push({ data: info.selected, label: "Chosen drive is not connected" });
  }

  return (
    <div style={{ marginTop: 18, maxWidth: 640 }} data-testid="pc-games-card">
      <RmCard title="PC games">
        <RmRow label="Install drive" sub="Games go to a Games folder on this drive">
          <RmChoice label="PC install drive" value={info.selected ?? ""} options={options} onChange={(path) => detach(choose(path))} />
        </RmRow>
        {info.selected && !info.selected_available && (
          <RmValueRow label="Drive not connected" sub="Installs wait until it is back; nothing goes to another drive" />
        )}
        {note && <RmValueRow label={note} />}
      </RmCard>
    </div>
  );
};
