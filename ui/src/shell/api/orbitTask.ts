export function isOrbitTaskRecord(
  task: {
    auxiliary_kind?: string | null;
    source_provider_id?: string | null;
    dataset?: string | null;
    task_type?: string | null;
    provider?: string | null;
    category?: string | null;
  }
): boolean {
  const auxLower = (task.auxiliary_kind ?? "").trim().toLowerCase();
  const spLower = (task.source_provider_id ?? "").trim().toLowerCase();
  const dsLower = (task.dataset ?? "").trim().toLowerCase();
  const ttLower = (task.task_type ?? "").trim().toLowerCase();
  const provLower = (task.provider ?? "").trim().toLowerCase();
  return (
    task.category === "orbit" ||
    auxLower === "aux_poeorb" ||
    auxLower === "aux_resorb" ||
    spLower === "orbit.sentinel-1.poeorb.v1" ||
    spLower === "sentinel1.orbit" ||
    provLower === "sentinel1.orbit" ||
    ttLower === "orbit" ||
    dsLower === "poeorb" ||
    dsLower === "resorb"
  );
}
