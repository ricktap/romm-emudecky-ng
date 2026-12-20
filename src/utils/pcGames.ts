import { finishPcInstall, logError, logInfo, logWarn } from "../api/backend";

/** The Deck's built-in controller (index 0 is silently ignored by Steam). */
const DECK_CONTROLLER = 15;
const CONFIG_SOURCE = 1;

function addToCollection(appId: number, name: string): Promise<void> {
  if (typeof collectionStore === "undefined" || typeof appStore === "undefined") return Promise.resolve();
  const overview = appStore.GetAppOverviewByAppID(appId);
  if (!overview) {
    logWarn(`pc game: no Steam overview for app ${appId}; not added to "${name}"`);
    return Promise.resolve();
  }
  const existing = collectionStore.userCollections.find((c) => c.displayName.toLowerCase() === name.toLowerCase());
  const collection = existing ?? collectionStore.NewUnsavedCollection(name, undefined, []);
  collection.AsDragDropCollection().AddApps([overview]);
  return collection.Save();
}

/**
 * After a PC game installed: put its tile in the PC collection and attach the mouse-pad controller layout. Both are
 * best effort (a failure is logged, the install stands). No-op for anything that is not a PC game.
 */
export async function finishPcGame(romId: number, appId: number): Promise<void> {
  const info = await finishPcInstall(romId);
  if (!info?.success || !info.pc) return;
  try {
    if (info.collection) await addToCollection(appId, info.collection);
  } catch (e) {
    logError(`pc game ${romId}: could not add the tile to "${info.collection}": ${e}`);
  }
  try {
    if (info.layout) {
      SteamClient.Input.SetSelectedConfigForApp(appId, DECK_CONTROLLER, info.layout.config_url, false, CONFIG_SOURCE);
      logInfo(`pc game ${romId}: controller layout ${info.layout.key} attached`);
    }
  } catch (e) {
    logError(`pc game ${romId}: could not attach the controller layout: ${e}`);
  }
}
