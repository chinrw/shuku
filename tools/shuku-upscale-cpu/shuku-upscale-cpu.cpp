// Minimal native NCNN CPU Real-ESRGAN upscaler companion for Shuku.
//
// Reads the same `.param`/`.bin` NCNN models used by `realesrgan-ncnn-vulkan` and
// `upscayl-ncnn`, executing purely on CPU via OpenMP + SIMD without Vulkan/llvmpipe.
// Accepts a compatible subset of CLI flags: `-i`, `-o`, `-n`, `-m`, `-s`, `-t`, `-j`, `-f`.

#include <algorithm>
#include <cerrno>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <map>
#include <png.h>
#include <string>
#include <vector>

#ifdef __linux__
#include <sched.h>
#endif

#include "ncnn/cpu.h"
#include "ncnn/net.h"

namespace {

constexpr int kDefaultScale = 2;
constexpr int kDefaultTile = 96;
constexpr int kMinTile = 32;
constexpr int kMaxTile = 2048;
constexpr int kDefaultThreads = 4;
constexpr int kMaxThreads = 64;
constexpr int kTilePad = 10;

struct Options {
    std::string input_path;
    std::string output_path;
    std::string model = "realesr-animevideov3";
    std::string models_dir;
    int scale = kDefaultScale;
    int tile = kDefaultTile;
    int threads = kDefaultThreads;
};

struct RgbImage {
    int width = 0;
    int height = 0;
    std::vector<uint8_t> pixels; // RGB8, row-major
};

void print_usage(const char* argv0) {
    std::fprintf(
        stderr,
        "Usage: %s -i in.png -o out.png -m models_dir [-n model] [-s scale] [-t tile] [-j threads] [-f png]\n",
        argv0
    );
}

bool parse_int(const char* raw, int& out) {
    if (!raw || *raw == '\0') return false;
    char* end = nullptr;
    errno = 0;
    long v = std::strtol(raw, &end, 10);
    if (errno != 0 || end == raw || *end != '\0') return false;
    if (v < -1000000 || v > 1000000) return false;
    out = static_cast<int>(v);
    return true;
}

// Accept either `N` (e.g. `4`) or `load:proc:save` (e.g. `1:4:2`), extracting `proc`.
bool parse_threads_arg(const char* raw, int& out) {
    if (!raw || *raw == '\0') return false;
    std::string s(raw);
    auto first_colon = s.find(':');
    if (first_colon == std::string::npos) {
        return parse_int(raw, out);
    }
    auto second_colon = s.find(':', first_colon + 1);
    std::string mid = (second_colon == std::string::npos)
        ? s.substr(first_colon + 1)
        : s.substr(first_colon + 1, second_colon - first_colon - 1);
    return parse_int(mid.c_str(), out);
}

bool read_png_rgb8(const std::string& path, RgbImage& out) {
    FILE* fp = std::fopen(path.c_str(), "rb");
    if (!fp) {
        std::fprintf(stderr, "failed to open input PNG %s: %s\n", path.c_str(), std::strerror(errno));
        return false;
    }

    uint8_t sig[8];
    if (std::fread(sig, 1, 8, fp) != 8 || png_sig_cmp(sig, 0, 8) != 0) {
        std::fprintf(stderr, "input file is not a valid PNG: %s\n", path.c_str());
        std::fclose(fp);
        return false;
    }

    png_structp png = png_create_read_struct(PNG_LIBPNG_VER_STRING, nullptr, nullptr, nullptr);
    if (!png) {
        std::fclose(fp);
        return false;
    }
    png_infop info = png_create_info_struct(png);
    if (!info) {
        png_destroy_read_struct(&png, nullptr, nullptr);
        std::fclose(fp);
        return false;
    }

    if (setjmp(png_jmpbuf(png))) {
        std::fprintf(stderr, "libpng failed while reading %s\n", path.c_str());
        png_destroy_read_struct(&png, &info, nullptr);
        std::fclose(fp);
        return false;
    }

    png_init_io(png, fp);
    png_set_sig_bytes(png, 8);
    png_read_info(png, info);

    png_uint_32 width = png_get_image_width(png, info);
    png_uint_32 height = png_get_image_height(png, info);
    int color_type = png_get_color_type(png, info);
    int bit_depth = png_get_bit_depth(png, info);

    if (width == 0 || height == 0 || width > 32768 || height > 32768) {
        std::fprintf(stderr, "unsupported PNG dimensions: %ux%u\n", width, height);
        png_destroy_read_struct(&png, &info, nullptr);
        std::fclose(fp);
        return false;
    }

    if (bit_depth == 16) png_set_strip_16(png);
    if (color_type == PNG_COLOR_TYPE_PALETTE) png_set_palette_to_rgb(png);
    if (color_type == PNG_COLOR_TYPE_GRAY && bit_depth < 8) png_set_expand_gray_1_2_4_to_8(png);
    if (png_get_valid(png, info, PNG_INFO_tRNS)) png_set_tRNS_to_alpha(png);
    if (color_type == PNG_COLOR_TYPE_GRAY || color_type == PNG_COLOR_TYPE_GRAY_ALPHA) {
        png_set_gray_to_rgb(png);
    }
    if (color_type & PNG_COLOR_MASK_ALPHA) {
        png_set_strip_alpha(png);
    }

    png_read_update_info(png, info);
    if (png_get_channels(png, info) != 3) {
        std::fprintf(stderr, "expected 3 RGB channels after PNG conversion\n");
        png_destroy_read_struct(&png, &info, nullptr);
        std::fclose(fp);
        return false;
    }

    out.width = static_cast<int>(width);
    out.height = static_cast<int>(height);
    const size_t stride = static_cast<size_t>(width) * 3;
    out.pixels.resize(stride * static_cast<size_t>(height));

    std::vector<png_bytep> rows(height);
    for (png_uint_32 y = 0; y < height; ++y) {
        rows[y] = out.pixels.data() + static_cast<size_t>(y) * stride;
    }

    png_read_image(png, rows.data());
    png_read_end(png, nullptr);
    png_destroy_read_struct(&png, &info, nullptr);
    std::fclose(fp);
    return true;
}

bool write_png_rgb8(const std::string& path, const RgbImage& img) {
    FILE* fp = std::fopen(path.c_str(), "wb");
    if (!fp) {
        std::fprintf(stderr, "failed to create output PNG %s: %s\n", path.c_str(), std::strerror(errno));
        return false;
    }

    png_structp png = png_create_write_struct(PNG_LIBPNG_VER_STRING, nullptr, nullptr, nullptr);
    if (!png) {
        std::fclose(fp);
        return false;
    }
    png_infop info = png_create_info_struct(png);
    if (!info) {
        png_destroy_write_struct(&png, nullptr);
        std::fclose(fp);
        return false;
    }

    if (setjmp(png_jmpbuf(png))) {
        std::fprintf(stderr, "libpng failed while writing %s\n", path.c_str());
        png_destroy_write_struct(&png, &info);
        std::fclose(fp);
        return false;
    }

    png_init_io(png, fp);
    // Shuku immediately re-encodes this temporary PNG into JPEG/L8, so prioritize speed.
    png_set_compression_level(png, 1);
    png_set_filter(png, PNG_FILTER_TYPE_BASE, PNG_FILTER_NONE);
    png_set_IHDR(
        png,
        info,
        static_cast<png_uint_32>(img.width),
        static_cast<png_uint_32>(img.height),
        8,
        PNG_COLOR_TYPE_RGB,
        PNG_INTERLACE_NONE,
        PNG_COMPRESSION_TYPE_DEFAULT,
        PNG_FILTER_TYPE_DEFAULT
    );
    png_write_info(png, info);

    const size_t stride = static_cast<size_t>(img.width) * 3;
    std::vector<png_const_bytep> rows(static_cast<size_t>(img.height));
    for (int y = 0; y < img.height; ++y) {
        rows[static_cast<size_t>(y)] = img.pixels.data() + static_cast<size_t>(y) * stride;
    }
    png_write_image(png, const_cast<png_bytepp>(rows.data()));
    png_write_end(png, nullptr);
    png_destroy_write_struct(&png, &info);
    if (std::fclose(fp) != 0) {
        std::fprintf(stderr, "failed to close output PNG %s: %s\n", path.c_str(), std::strerror(errno));
        return false;
    }
    return true;
}

bool resolve_model_files(
    const std::string& models_dir,
    const std::string& model,
    int scale,
    std::string& param_path,
    std::string& bin_path
) {
    namespace fs = std::filesystem;
    fs::path dir(models_dir);
    std::vector<std::string> stems = {
        model + "-x" + std::to_string(scale),
        model,
    };
    for (const auto& stem : stems) {
        fs::path p = dir / (stem + ".param");
        fs::path b = dir / (stem + ".bin");
        if (fs::is_regular_file(p) && fs::is_regular_file(b)) {
            param_path = p.string();
            bin_path = b.string();
            return true;
        }
    }
    std::fprintf(
        stderr,
        "model files not found in %s for model=%s scale=%d\n",
        models_dir.c_str(),
        model.c_str(),
        scale
    );
    return false;
}

#ifdef __linux__
// Pin threads within a single L3 cache domain (CCD) when allowed CPUs span multiple L3 domains
// (common on multi-CCD Ryzen / EPYC hosts and LXC containers with interleaved vCPU numbering).
// Keeps L3-resident tiles (~10-15 MiB) inside one 32 MiB L3 without cross-CCD coherence bounces.
void pin_to_single_l3_domain(int threads) {
    if (threads <= 1) return;
    cpu_set_t allowed;
    CPU_ZERO(&allowed);
    if (sched_getaffinity(0, sizeof(allowed), &allowed) != 0) return;

    std::vector<int> allowed_cpus;
    for (int cpu = 0; cpu < CPU_SETSIZE; ++cpu) {
        if (CPU_ISSET(cpu, &allowed)) allowed_cpus.push_back(cpu);
    }
    if (static_cast<int>(allowed_cpus.size()) <= threads) return;

    std::map<std::string, std::vector<int>> l3_groups;
    for (int cpu : allowed_cpus) {
        std::string path =
            "/sys/devices/system/cpu/cpu" + std::to_string(cpu) + "/cache/index3/shared_cpu_list";
        std::ifstream file(path);
        std::string key;
        if (!file || !std::getline(file, key) || key.empty()) {
            return; // Topology unavailable; leave scheduler affinity untouched.
        }
        l3_groups[key].push_back(cpu);
    }
    if (l3_groups.size() <= 1) return;

    const std::vector<int>* best = nullptr;
    for (const auto& [_, cpus] : l3_groups) {
        if (static_cast<int>(cpus.size()) < threads) continue;
        if (!best || cpus.size() > best->size() || (cpus.size() == best->size() && cpus[0] < (*best)[0])) {
            best = &cpus;
        }
    }
    if (!best) return;

    cpu_set_t pinned;
    CPU_ZERO(&pinned);
    for (int cpu : *best) CPU_SET(cpu, &pinned);
    (void)sched_setaffinity(0, sizeof(pinned), &pinned);
}
#endif

} // namespace

int main(int argc, char** argv) {
    Options opt;
    for (int i = 1; i < argc; ++i) {
        const std::string arg = argv[i];
        auto need_val = [&](const char* flag) -> const char* {
            if (i + 1 >= argc) {
                std::fprintf(stderr, "missing value for %s\n", flag);
                return nullptr;
            }
            return argv[++i];
        };
        if (arg == "-h" || arg == "--help") {
            print_usage(argv[0]);
            return 0;
        } else if (arg == "-i") {
            const char* v = need_val("-i");
            if (!v) return 2;
            opt.input_path = v;
        } else if (arg == "-o") {
            const char* v = need_val("-o");
            if (!v) return 2;
            opt.output_path = v;
        } else if (arg == "-n") {
            const char* v = need_val("-n");
            if (!v) return 2;
            opt.model = v;
        } else if (arg == "-m") {
            const char* v = need_val("-m");
            if (!v) return 2;
            opt.models_dir = v;
        } else if (arg == "-s") {
            const char* v = need_val("-s");
            if (!v || !parse_int(v, opt.scale) || opt.scale < 2 || opt.scale > 4) {
                std::fprintf(stderr, "invalid -s scale value\n");
                return 2;
            }
        } else if (arg == "-t") {
            const char* v = need_val("-t");
            int tile = 0;
            if (!v || !parse_int(v, tile) || tile < 0 || tile > kMaxTile) {
                std::fprintf(stderr, "invalid -t tile value\n");
                return 2;
            }
            opt.tile = (tile == 0) ? kDefaultTile : std::max(tile, kMinTile);
        } else if (arg == "-j") {
            const char* v = need_val("-j");
            int threads = 0;
            if (!v || !parse_threads_arg(v, threads) || threads < 1 || threads > kMaxThreads) {
                std::fprintf(stderr, "invalid -j threads value\n");
                return 2;
            }
            opt.threads = threads;
        } else if (arg == "-f") {
            const char* v = need_val("-f");
            if (!v || std::strcmp(v, "png") != 0) {
                std::fprintf(stderr, "only -f png is supported\n");
                return 2;
            }
        } else {
            std::fprintf(stderr, "unknown option: %s\n", arg.c_str());
            return 2;
        }
    }

    if (opt.input_path.empty() || opt.output_path.empty() || opt.models_dir.empty()) {
        print_usage(argv[0]);
        return 2;
    }

    std::string param_path;
    std::string bin_path;
    if (!resolve_model_files(opt.models_dir, opt.model, opt.scale, param_path, bin_path)) {
        return 3;
    }

    RgbImage src;
    if (!read_png_rgb8(opt.input_path, src)) {
        return 4;
    }

#ifdef __linux__
    pin_to_single_l3_domain(opt.threads);
#endif

    ncnn::Net net;
    net.opt.use_vulkan_compute = false;
    net.opt.num_threads = opt.threads;
    net.opt.use_fp16_packed = true;
    net.opt.use_fp16_storage = true;
    net.opt.use_fp16_arithmetic = false;
#if defined(__x86_64__) || defined(_M_X64)
    net.opt.use_bf16_storage = (ncnn::cpu_support_x86_avx512_bf16() != 0);
#else
    net.opt.use_bf16_storage = false;
#endif

    if (net.load_param(param_path.c_str()) != 0) {
        std::fprintf(stderr, "ncnn load_param failed: %s\n", param_path.c_str());
        return 5;
    }
    if (net.load_model(bin_path.c_str()) != 0) {
        std::fprintf(stderr, "ncnn load_model failed: %s\n", bin_path.c_str());
        return 5;
    }
    if (net.input_indexes().empty() || net.output_indexes().empty()) {
        std::fprintf(stderr, "ncnn model has no input or output blobs\n");
        return 5;
    }
    const int input_idx = net.input_indexes()[0];
    const int output_idx = net.output_indexes()[0];

    const int w = src.width;
    const int h = src.height;
    const int scale = opt.scale;
    const int tile = opt.tile;
    const int out_w = w * scale;
    const int out_h = h * scale;

    RgbImage dst;
    dst.width = out_w;
    dst.height = out_h;
    dst.pixels.resize(static_cast<size_t>(out_w) * static_cast<size_t>(out_h) * 3);

    const float norm_vals[3] = {1.f / 255.f, 1.f / 255.f, 1.f / 255.f};
    const float denorm_vals[3] = {255.f, 255.f, 255.f};

    const int tiles_x = (w + tile - 1) / tile;
    const int tiles_y = (h + tile - 1) / tile;
    std::vector<uint8_t> tile_rgb;

    for (int ty = 0; ty < tiles_y; ++ty) {
        for (int tx = 0; tx < tiles_x; ++tx) {
            const int x0 = tx * tile;
            const int y0 = ty * tile;
            const int x1 = std::min(x0 + tile, w);
            const int y1 = std::min(y0 + tile, h);

            const int req_x0 = x0 - kTilePad;
            const int req_y0 = y0 - kTilePad;
            const int req_x1 = x1 + kTilePad;
            const int req_y1 = y1 + kTilePad;

            const int px0 = std::max(req_x0, 0);
            const int py0 = std::max(req_y0, 0);
            const int px1 = std::min(req_x1, w);
            const int py1 = std::min(req_y1, h);

            const int pad_left = px0 - req_x0;
            const int pad_top = py0 - req_y0;
            const int pad_right = req_x1 - px1;
            const int pad_bottom = req_y1 - py1;

            ncnn::Mat roi = ncnn::Mat::from_pixels_roi(
                src.pixels.data(),
                ncnn::Mat::PIXEL_RGB,
                w,
                h,
                px0,
                py0,
                px1 - px0,
                py1 - py0
            );

            ncnn::Mat in_tile;
            if (pad_left > 0 || pad_top > 0 || pad_right > 0 || pad_bottom > 0) {
                ncnn::copy_make_border(
                    roi,
                    in_tile,
                    pad_top,
                    pad_bottom,
                    pad_left,
                    pad_right,
                    ncnn::BORDER_REPLICATE,
                    0.f,
                    net.opt
                );
            } else {
                in_tile = roi;
            }

            in_tile.substract_mean_normalize(nullptr, norm_vals);

            ncnn::Extractor ex = net.create_extractor();
            if (ex.input(input_idx, in_tile) != 0) {
                std::fprintf(stderr, "ncnn extractor input failed\n");
                return 6;
            }
            ncnn::Mat out_tile;
            if (ex.extract(output_idx, out_tile) != 0) {
                std::fprintf(stderr, "ncnn extractor extract failed\n");
                return 6;
            }

            const int crop_x0 = kTilePad * scale;
            const int crop_y0 = kTilePad * scale;
            const int crop_w = (x1 - x0) * scale;
            const int crop_h = (y1 - y0) * scale;

            // Check the padded tile before cropping: a larger scale would also fit
            // the destination rectangle but would discard part of every tile.
            const int expected_w = in_tile.w * scale;
            const int expected_h = in_tile.h * scale;
            if (out_tile.c != 3 || out_tile.w != expected_w || out_tile.h != expected_h) {
                std::fprintf(
                    stderr,
                    "unexpected ncnn tile output %dx%dx%d (expected %dx%dx3 for %dx)\n",
                    out_tile.w,
                    out_tile.h,
                    out_tile.c,
                    expected_w,
                    expected_h,
                    scale
                );
                return 6;
            }

            out_tile.substract_mean_normalize(nullptr, denorm_vals);
            tile_rgb.resize(static_cast<size_t>(out_tile.w) * static_cast<size_t>(out_tile.h) * 3);
            out_tile.to_pixels(tile_rgb.data(), ncnn::Mat::PIXEL_RGB);

            for (int row = 0; row < crop_h; ++row) {
                uint8_t* dst_row = dst.pixels.data()
                    + (static_cast<size_t>(y0 * scale + row) * static_cast<size_t>(out_w)
                       + static_cast<size_t>(x0 * scale))
                        * 3;
                const uint8_t* src_row = tile_rgb.data()
                    + (static_cast<size_t>(crop_y0 + row) * static_cast<size_t>(out_tile.w)
                       + static_cast<size_t>(crop_x0))
                        * 3;
                std::memcpy(dst_row, src_row, static_cast<size_t>(crop_w) * 3);
            }
        }
    }

    if (!write_png_rgb8(opt.output_path, dst)) {
        return 7;
    }
    return 0;
}
