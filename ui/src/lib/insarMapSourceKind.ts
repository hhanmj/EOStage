export function resolveInsarMapSourceKindOverride(
  activeL2Engine?: string | null,
): "local_rust_sbas" | "remote_hpc" | null {
  if (activeL2Engine === "rust_local") return "local_rust_sbas";
  if (activeL2Engine === "remote_ssh_slurm") return "remote_hpc";
  return null;
}
