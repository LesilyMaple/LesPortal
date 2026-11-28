#include "ReadBarcode.h"
#include "pixels.h"

int main()
try
{
    auto src = read_image();
    const auto options = ZXing::ReaderOptions()
                             .formats(ZXing::BarcodeFormat::QRCode)
                             .tryInvert(true)
                             .tryHarder(true)
                             .textMode(ZXing::TextMode::Plain);
    auto read = [&](const Pixels &p) {
        return ZXing::ReadBarcode({p.rgba.data(), p.w, p.h, ZXing::ImageFormat::RGBA}, options);
    };
    auto result = read(src);
    // Give small modules a second chance without allocating a second desktop-sized image.
    if (!result.isValid() && uint64_t(src.w) * src.h <= 8ULL * 1024 * 1024)
    {
        Pixels larger{2 * src.w, 2 * src.h, std::vector<uint8_t>(src.rgba.size() * 4)};
        for (int y = 0; y < larger.h; ++y)
        {
            for (int x = 0; x < larger.w; ++x)
            {
                auto i = (size_t(y / 2) * src.w + x / 2) * 4;
                std::copy_n(src.rgba.data() + i, 4, larger.rgba.data() + (size_t(y) * larger.w + x) * 4);
            }
        }
        result = read(larger);
    }
    write_text(result.isValid() ? result.text() : "");
    return std::cout ? 0 : 2;
}
catch (const std::exception &error)
{
    std::cerr << error.what();
    return 1;
}
