# 原生 NCNN CPU 超分伴生程序：直接复用 realesrgan-ncnn-vulkan / upscayl-ncnn 的 .param/.bin 模型，
# 在 CPU 上通过 OpenMP + SIMD 执行 2x 超分，不依赖 Vulkan 或 llvmpipe。
{
  lib,
  stdenv,
  ncnn,
  libpng,
  realesrgan-ncnn-vulkan,
}:
let
  version = (lib.importTOML ../crates/shuku-server/Cargo.toml).package.version;
in
stdenv.mkDerivation {
  pname = "shuku-upscale-cpu";
  inherit version;
  src = ../tools/shuku-upscale-cpu;

  buildInputs = [
    ncnn
    libpng
  ];

  buildPhase = ''
    runHook preBuild
    $CXX -O3 -std=c++17 -fopenmp -Wall -Wextra -Werror \
      shuku-upscale-cpu.cpp -lncnn -lpng -o shuku-upscale-cpu
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    install -Dm755 shuku-upscale-cpu "$out/bin/shuku-upscale-cpu"
    # Reuse the model archive, not the GPU executable or its Vulkan runtime.
    install -Dm444 -t "$out/share/models" \
      ${realesrgan-ncnn-vulkan.models}/models/realesr-animevideov3-x2.{param,bin}
    runHook postInstall
  '';

  meta = {
    description = "Native NCNN CPU Real-ESRGAN upscaler companion for Shuku";
    license = lib.licenses.mit;
    mainProgram = "shuku-upscale-cpu";
    platforms = lib.platforms.linux;
  };
}
