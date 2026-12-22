# dxvkdump — what DXVK asks of a Vulkan driver's shader compiler

A minimal Direct3D 11 program (`dxvkdump.cpp`) drawing with `lit.hlsl` - a
lit, textured, alpha-tested mesh, the shape most of a Unity game's draws
take - run on Windows under DXVK so its shader dump writes the SPIR-V it
makes. That SPIR-V is what Muninn's compiler (`userland/shader`) must take
for DXVK to run on Muninn; `userland/shader/tests/dxvk.rs` compiles the
capture and says how far each shader gets.

## Making a capture

1. `build.bat` (MSVC Build Tools) builds `dxvkdump.exe`.
2. Put it, `lit.hlsl`, and DXVK's x64 `d3d11.dll` and `dxgi.dll` (DXVK
   release from github.com/doitsujin/dxvk) in one folder.
3. Run it with
   `DXVK_SHADER_DUMP_PATH=<dir>`,
   `DXVK_CONFIG="dxvk.enableDescriptorHeap = False; dxvk.enableDescriptorBuffer = False; dxvk.enableGraphicsPipelineLibrary = False"`
   - the descriptor path a driver without those extensions gets. (The
   SPIR-V came out byte-identical either way for this shader: DXVK maps
   descriptors outside the module.)
4. `spvdis.py` reads the `.spv` files.

`capture-2026-12-22/`: DXVK 3.2.1 over the laptop's NVIDIA Windows driver.

## How DXVK lays out a draw (from the capture)

- **Set 0, binding 0: a sampler heap** - a runtime array of samplers.
  A draw's sampler is an index into it, read from **push constants**
  (`push_data.s0`, 16 bits).
- **Set 1: constant buffers** (`cb1` at binding 1), uniform blocks.
- **Set 2: texture views** (`t0` at binding 0) - images without samplers;
  a sample is `OpSampledImage(image, heap[index])` then the sample.
- SPIR-V 1.6, Vulkan memory model, `SignedZeroInfNanPreserve` (so no
  folding of x*0), `NoContraction` on separately rounded products.

## The work list, from lit.fs (the vertex shader already compiles)

In the order the pixel shader meets them:

1. **Types**: `OpTypeRuntimeArray`, 16-bit integers (`Int16`).
2. **Push constants** (storage class 9): the driver's
   `vkCmdPushConstants`, read by the compiler from a constant buffer.
3. **Separate images and samplers**: the image's header index from set 2,
   the sampler's index from the heap at a dynamic offset, combined into a
   handle in a register; TEX in its bindless form.
4. **Calls**: two functions - inline them.
5. **Control flow**: `OpSelectionMerge`/`OpBranchConditional` (the alpha
   test), `OpLoopMerge` and `OpPhi` (the fog loop) - blocks, branches,
   predicates (FSETP/ISETP), and Volta+ convergence (BSSY/BSYNC).
6. **Demote** (`OpDemoteToHelperInvocation`, HLSL's discard).
7. **Integers**: `OpIAdd`, `OpSLessThanEqual`, `OpUConvert`, `OpBitcast`.
8. Done already for this capture: `Fma`, `InverseSqrt`, `Exp2`, `Log2`
   (`pow`), `NClamp` (saturate as FADD.SAT), `FNegate`/`FSub` as source
   modifiers.

Then: what a real game's shaders add - explicit LOD and bias, gathers,
fetches, more of GLSL.std.450, storage buffers, depth.
