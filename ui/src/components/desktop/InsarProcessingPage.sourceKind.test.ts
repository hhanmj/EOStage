import { describe, expect, it } from "vitest";
import { resolveInsarMapSourceKindOverride } from "./InsarProcessingPage";

describe("resolveInsarMapSourceKindOverride", () => {
  it("maps remote_ssh_slurm to remote_hpc", () => {
    expect(resolveInsarMapSourceKindOverride("remote_ssh_slurm")).toBe("remote_hpc");
  });

  it("maps rust_local to local_rust_sbas", () => {
    expect(resolveInsarMapSourceKindOverride("rust_local")).toBe("local_rust_sbas");
  });

  it("returns null for other or unset engines", () => {
    expect(resolveInsarMapSourceKindOverride("hyp3_cloud")).toBeNull();
    expect(resolveInsarMapSourceKindOverride("local_mintpy")).toBeNull();
    expect(resolveInsarMapSourceKindOverride(null)).toBeNull();
    expect(resolveInsarMapSourceKindOverride(undefined)).toBeNull();
  });
});
