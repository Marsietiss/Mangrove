// GPU-RECOMPILE-3 route 1 (LARP_MESH_REPACK=split): the amplification stage of a split mesh
// draw. One thread a group: console mesh group g launches K mesh groups, each told {g, K}; the
// split mesh program reads its group as g * K + j (larp-shader bitcode::Module::mesh_split).
// Built with dxc (Windows SDK 10.0.26100) for K = 1..4: dxc -T as_6_5 -E main -D K=<k>.
struct LarpSplit { uint g; uint k; };
groupshared LarpSplit p;
[numthreads(1, 1, 1)]
void main(uint3 gid : SV_GroupID) {
    p.g = gid.x;
    p.k = K;
    DispatchMesh(K, 1, 1, p);
}
