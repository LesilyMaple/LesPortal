#include "pixels.h"
#include <filesystem>
#include <fstream>
#include <onnxruntime_cxx_api.h>

struct Box
{
    int left, top, right, bottom;
};
struct Line
{
    Box box;
    std::string text;
};
enum class Normalization
{
    ImageNet,
    Half
};

// Pixel centres in the source and destination use the same bilinear convention as the models.
static std::vector<float> tensor(const Pixels &pixels, Box roi, int w, int h, int content_w, Normalization norm,
                                 bool upside_down = false)
{
    std::vector<float> data(size_t(3) * w * h, 0);
    constexpr float mean[] = {0.485f, 0.456f, 0.406f};
    constexpr float dev[] = {0.229f, 0.224f, 0.225f};
    for (int y = 0; y < h; ++y)
    {
        float fy = std::clamp((y + 0.5f) / h * (roi.bottom - roi.top) - 0.5f, 0.f, float(roi.bottom - roi.top - 1));
        if (upside_down)
            fy = (roi.bottom - roi.top - 1) - fy;
        int y0 = roi.top + int(fy), y1 = std::min(y0 + 1, roi.bottom - 1);
        float a = fy - int(fy);
        for (int x = 0; x < content_w; ++x)
        {
            float fx = std::clamp((x + 0.5f) / content_w * (roi.right - roi.left) - 0.5f, 0.f,
                                  float(roi.right - roi.left - 1));
            if (upside_down)
                fx = (roi.right - roi.left - 1) - fx;
            int x0 = roi.left + int(fx), x1 = std::min(x0 + 1, roi.right - 1);
            float b = fx - int(fx);
            for (int c = 0; c < 3; ++c)
            {
                // PP-OCR exports in this package were trained on OpenCV BGR images.
                auto at = [&](int px, int py) { return pixels.rgba[4 * (size_t(py) * pixels.w + px) + (2 - c)]; };
                float v =
                    ((1 - a) * ((1 - b) * at(x0, y0) + b * at(x1, y0)) + a * ((1 - b) * at(x0, y1) + b * at(x1, y1))) /
                    255.f;
                data[(size_t(c) * h + y) * w + x] =
                    norm == Normalization::ImageNet ? (v - mean[c]) / dev[c] : 2 * v - 1;
            }
        }
    }
    return data;
}

static Ort::Value infer(Ort::Session &session, std::vector<float> &data, int w, int h)
{
    auto memory = Ort::MemoryInfo::CreateCpu(OrtArenaAllocator, OrtMemTypeDefault);
    std::array<int64_t, 4> shape{1, 3, h, w};
    auto input = Ort::Value::CreateTensor<float>(memory, data.data(), data.size(), shape.data(), shape.size());
    constexpr const char *input_name = "x";
    constexpr const char *output_name = "fetch_name_0";
    auto results = session.Run(Ort::RunOptions{nullptr}, &input_name, &input, 1, &output_name, 1);
    return std::move(results.front());
}

static std::vector<Box> detect(Ort::Session &session, const Pixels &src)
{
    const double ratio = std::min(1.0, 1920.0 / std::max(src.w, src.h));
    auto aligned = [&](int size) { return std::max(32, int(std::lround(size * ratio / 32)) * 32); };
    int w = aligned(src.w), h = aligned(src.h);
    auto data = tensor(src, {0, 0, src.w, src.h}, w, h, w, Normalization::ImageNet);
    auto out = infer(session, data, w, h);
    auto shape = out.GetTensorTypeAndShapeInfo().GetShape();
    if (shape.size() != 4 || shape[0] != 1 || shape[1] != 1 || shape[2] <= 0 || shape[3] <= 0 || shape[2] > 4096 ||
        shape[3] > 4096)
        throw std::runtime_error("unexpected detector output");
    h = int(shape[2]);
    w = int(shape[3]);
    auto *scores = out.GetTensorData<float>();
    std::vector<uint8_t> mask(size_t(w) * h);
    for (size_t i = 0; i < mask.size(); ++i)
        mask[i] = scores[i] >= .3f;
    // The differentiable-binarization detector returns a shrunken text region per line.
    // Flood fill its 8-connected components, filter noise and expand to original glyph bounds.
    std::vector<Box> boxes;
    std::vector<int> pending;
    for (int seed = 0; seed < w * h; ++seed)
    {
        if (!mask[seed])
            continue;
        mask[seed] = 0;
        pending.assign(1, seed);
        int l = seed % w, r = l, t = seed / w, b = t;
        float sum = 0;
        for (size_t cursor = 0; cursor < pending.size(); ++cursor)
        {
            int i = pending[cursor], x = i % w, y = i / w;
            l = std::min(l, x);
            r = std::max(r, x);
            t = std::min(t, y);
            b = std::max(b, y);
            sum += scores[i];
            for (int ny = std::max(0, y - 1); ny <= std::min(h - 1, y + 1); ++ny)
                for (int nx = std::max(0, x - 1); nx <= std::min(w - 1, x + 1); ++nx)
                {
                    int n = ny * w + nx;
                    if (mask[n])
                    {
                        mask[n] = 0;
                        pending.push_back(n);
                    }
                }
        }
        if (r - l < 2 || b - t < 2 || sum / pending.size() < .5f)
            continue;
        double margin = 1.5 * pending.size() / (2.0 * (r - l + b - t + 2));
        boxes.push_back({std::max(0, int(std::floor((l - margin) * src.w / w))),
                         std::max(0, int(std::floor((t - margin) * src.h / h))),
                         std::min(src.w, int(std::ceil((r + 1 + margin) * src.w / w))),
                         std::min(src.h, int(std::ceil((b + 1 + margin) * src.h / h)))});
    }
    std::sort(boxes.begin(), boxes.end(),
              [](Box a, Box b) { return a.top == b.top ? a.left < b.left : a.top < b.top; });
    // Use a fixed top threshold per row so the ordering relation stays transitive.
    for (size_t row = 0; row < boxes.size();)
    {
        size_t end = row + 1;
        int threshold = boxes[row].top + (boxes[row].bottom - boxes[row].top) / 2;
        while (end < boxes.size() && boxes[end].top <= threshold)
            ++end;
        std::stable_sort(boxes.begin() + row, boxes.begin() + end, [](Box a, Box b) { return a.left < b.left; });
        row = end;
    }
    return boxes;
}

static std::string recognize(Ort::Session &cls, Ort::Session &rec, const Pixels &image, Box b,
                             const std::vector<std::string> &alphabet)
{
    double ratio = double(b.right - b.left) / (b.bottom - b.top);
    auto direction = tensor(image, b, 160, 80, std::clamp(int(std::ceil(80 * ratio)), 1, 160), Normalization::Half);
    auto orientation = infer(cls, direction, 160, 80);
    if (orientation.GetTensorTypeAndShapeInfo().GetElementCount() != 2)
        throw std::runtime_error("unexpected orientation output");
    const float *probs = orientation.GetTensorData<float>();
    int content = std::clamp(int(std::ceil(48 * ratio)), 1, 4096);
    int w = std::max(320, (content + 7) / 8 * 8);
    auto input = tensor(image, b, w, 48, content, Normalization::Half, probs[1] > .9f && probs[1] > probs[0]);
    auto out = infer(rec, input, w, 48);
    auto shape = out.GetTensorTypeAndShapeInfo().GetShape();
    if (shape.size() != 3 || shape[0] != 1 || shape[2] != int64_t(alphabet.size()))
        throw std::runtime_error("model/dictionary mismatch");
    std::string text;
    int previous = -1;
    const float *values = out.GetTensorData<float>();
    for (int64_t step = 0; step < shape[1]; ++step)
    {
        const float *p = values + step * alphabet.size();
        int best = int(std::max_element(p, p + alphabet.size()) - p);
        if (best != 0 && best != previous)
            text.append(alphabet[best]);
        previous = best;
    }
    return text;
}

int wmain(int argc, wchar_t **argv)
try
{
    if (argc != 2)
        throw std::runtime_error("expected model directory");
    const std::filesystem::path models(argv[1]);
    std::ifstream dict(models / L"ppocrv5_dict.txt", std::ios::binary);
    if (!dict)
        throw std::runtime_error("cannot read PP-OCRv5 dictionary");
    std::vector<std::string> alphabet{""};
    for (std::string line; std::getline(dict, line);)
    {
        if (!line.empty() && line.back() == '\r')
            line.pop_back();
        alphabet.push_back(std::move(line));
    }
    alphabet.push_back(" ");
    Pixels pixels = read_image();
    Ort::Env env(ORT_LOGGING_LEVEL_ERROR, "screenshot");
    Ort::SessionOptions opts;
    opts.SetIntraOpNumThreads(2);
    Ort::Session det(env, (models / L"ch_PP-OCRv5_mobile_det.onnx").c_str(), opts);
    auto boxes = detect(det, pixels);
    std::vector<Line> lines;
    if (!boxes.empty())
    {
        Ort::Session cls(env, (models / L"ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx").c_str(), opts);
        Ort::Session rec(env, (models / L"ch_PP-OCRv5_rec_mobile.onnx").c_str(), opts);
        for (Box b : boxes)
        {
            auto text = recognize(cls, rec, pixels, b, alphabet);
            if (!text.empty())
                lines.push_back({b, std::move(text)});
        }
    }
    write_number(uint32_t(lines.size()));
    for (const auto &line : lines)
    {
        const auto b = line.box;
        write_number(b.left);
        write_number(b.top);
        write_number(b.right - b.left);
        write_number(b.bottom - b.top);
        write_text(line.text);
    }
    return std::cout ? 0 : 2;
}
catch (const std::exception &error)
{
    std::cerr << error.what();
    return 1;
}
