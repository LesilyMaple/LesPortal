#include "ReadBarcode.h"
#include "pixels.h"

// Use the same BT.601 integer weights and nearest-neighbour retry as LesTool.
static std::vector<uint8_t> grayscale(const Pixels &src)
{
    std::vector<uint8_t> gray(size_t(src.w) * src.h);
    for (size_t i = 0; i < gray.size(); ++i)
    {
        const auto *p = &src.rgba[4 * i];
        gray[i] = static_cast<uint8_t>((30 * p[0] + 59 * p[1] + 11 * p[2]) / 100);
    }
    return gray;
}

static std::string read_both(std::vector<uint8_t> &gray, int width, int height,
                             const ZXing::ReaderOptions &options)
{
    const auto read = [&] {
        auto result = ZXing::ReadBarcode({gray.data(), width, height, ZXing::ImageFormat::Lum}, options);
        return result.isValid() ? result.text() : std::string{};
    };
    if (auto text = read(); !text.empty())
        return text;
    for (auto &p : gray)
        p = 255 - p;
    return read();
}

int main()
try
{
    auto src = read_image();
    auto gray = grayscale(src);
    std::vector<uint8_t>().swap(src.rgba);
    const auto options = ZXing::ReaderOptions()
                             .formats(ZXing::BarcodeFormat::QRCode)
                             .tryInvert(false)
                             .tryHarder(true)
                             .textMode(ZXing::TextMode::Plain);

    auto text = read_both(gray, src.w, src.h, options);
    if (text.empty())
    {
        // The first pass left gray inverted. Restore each module as it is copied.
        int width = 2 * src.w, height = 2 * src.h;
        std::vector<uint8_t> larger(size_t(width) * height);
        for (int y = 0; y < src.h; ++y)
        {
            auto *row = larger.data() + size_t(2 * y) * width;
            for (int x = 0; x < src.w; ++x)
                row[2 * x] = row[2 * x + 1] = 255 - gray[size_t(y) * src.w + x];
            std::copy_n(row, width, row + width);
        }
        std::vector<uint8_t>().swap(gray);
        text = read_both(larger, width, height, options);
    }
    write_text(text);
    return std::cout ? 0 : 2;
}
catch (const std::exception &)
{
    std::cerr << "QR decoder failed";
    return 1;
}
