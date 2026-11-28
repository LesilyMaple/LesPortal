#pragma once
#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <fcntl.h>
#include <io.h>
#include <iostream>
#include <stdexcept>
#include <string>
#include <vector>

struct Pixels
{
    int w, h;
    std::vector<uint8_t> rgba;
};

inline Pixels read_image()
{
    _setmode(_fileno(stdin), _O_BINARY);
    _setmode(_fileno(stdout), _O_BINARY);
    std::array<uint32_t, 2> size{};
    if (!std::cin.read(reinterpret_cast<char *>(size.data()), sizeof(size)) || !size[0] || !size[1] ||
        size[0] > 65536 || size[1] > 65536 || uint64_t(size[0]) * size[1] > 128ULL * 1024 * 1024)
        throw std::runtime_error("invalid capture dimensions");
    Pixels p{int(size[0]), int(size[1]), std::vector<uint8_t>(size_t(size[0]) * size[1] * 4)};
    if (!std::cin.read(reinterpret_cast<char *>(p.rgba.data()), p.rgba.size()))
        throw std::runtime_error("incomplete capture");
    return p;
}

inline void write_number(uint32_t n)
{
    std::cout.write(reinterpret_cast<const char *>(&n), sizeof(n));
}
inline void write_text(const std::string &s)
{
    write_number(uint32_t(s.size()));
    std::cout.write(s.data(), s.size());
}
