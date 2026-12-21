/** The states of EmuDeck's configuration; anything but `ok` stops downloads and installs. */
export type EmuDeckHealth = "ok" | "absent" | "unreadable" | "invalid" | "root_missing";

export interface EmuDeckHealthInfo {
  health: EmuDeckHealth;
  ok: boolean;
  /** One short sentence for the banner. */
  message: string;
  /** EmuDeck's `storagePath` (the parent of `Emulation/`) when it could be read. */
  storage_path: string | null;
  /** `true` when the storage location differs from the one the user last accepted (EmuDeck moved to another drive). */
  moved?: boolean;
  /** The location that was accepted before; present with `moved`. */
  accepted_path?: string;
  /** Recorded installs, and how many of their files are no longer on disk; present with `moved`. */
  installed?: number;
  missing?: number;
}

/** What a new PC tile needs from the Steam client (`finish_pc_install`). */
export interface PcFinishInfo {
  success: boolean;
  pc: boolean;
  app_id?: number | null;
  /** Collection the tile is added to. */
  collection?: string;
  /** The mouse-pad layout written for the tile, `null` when there is no template or Steam folder. */
  layout?: { key: string; config_url: string } | null;
}

/** One drive PC games can be installed on. */
export interface PcInstallDrive {
  path: string;
  label: string;
  kind: "internal" | "external";
  free_bytes: number | null;
  install_root: string;
}

export interface PcInstallDrives {
  success: boolean;
  drives: PcInstallDrive[];
  /** Mount point of the chosen drive, `null` until one is chosen. */
  selected: string | null;
  /** False when the chosen drive is not mounted right now (installs are refused, never redirected). */
  selected_available: boolean;
}
