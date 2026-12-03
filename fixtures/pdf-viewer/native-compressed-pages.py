"""Generate the large image-backed PDF for the native Files preview witness."""

from pathlib import Path
import argparse
import zlib


MIB = 1024 * 1024
WIDTH, HEIGHT = 192, 256
PAGE = "0 0 540 720"
PAINT = b"q 492 0 0 672 24 24 cm /Scan Do Q\n"


def image(color, seed):
    rgb = bytearray()
    alpha = bytearray()
    for y in range(HEIGHT):
        rgb.append(1)  # PNG Sub predictor
        previous = (0, 0, 0)
        for x in range(WIDTH):
            pixel = color
            if x < 12 or x >= WIDTH - 12 or y < 12 or y >= HEIGHT - 12:
                pixel = ((x * 13 + y * 7 + seed) % 256, (x * x + y * 3) % 256, (x + 17 * y) % 256)
            rgb.extend((current - prior) % 256 for current, prior in zip(pixel, previous))
            alpha.append(128 if pixel != color else 255)
            previous = pixel
    return zlib.compress(rgb), zlib.compress(alpha)


def write_pdf(output):
    offsets = {}
    with output.open("xb") as pdf:
        def object_start(number, body):
            offsets[number] = pdf.tell()
            pdf.write(f"{number} 0 obj\n{body}\n".encode("ascii"))

        def dictionary(number, body):
            object_start(number, f"<< {body} >>")
            pdf.write(b"endobj\n")

        def stream_header(length, fields):
            return f"<< /Length {length}{fields} >>\nstream"

        end_stream = b"\nendstream\nendobj\n"

        def stream(number, body, fields=""):
            object_start(number, stream_header(len(body), fields))
            pdf.write(body)
            pdf.write(end_stream)

        def pad(number, end):
            start = pdf.tell() + len(f"{number} 0 obj\n{stream_header('0000000000', '')}\n")
            length = end - start - len(end_stream)
            if length < 0:
                raise ValueError("padding does not fit before the image range")
            object_start(number, stream_header(f"{length:010d}", ""))
            pdf.seek(length, 1)
            pdf.write(end_stream)

        def compressed_image(number, padding, boundary, color, seed):
            rgb, alpha = image(color, seed)
            fields = (f" /Type /XObject /Subtype /Image /Width {WIDTH} /Height {HEIGHT}"
                      " /BitsPerComponent 8 /Filter /FlateDecode")
            rgb_fields = (f"{fields} /ColorSpace /DeviceRGB /SMask {number + 1} 0 R"
                          f" /DecodeParms << /Predictor 15 /Colors 3 /BitsPerComponent 8 /Columns {WIDTH} >>")
            header_size = len(f"{number} 0 obj\n{stream_header(len(rgb), rgb_fields)}\n")
            pad(padding, boundary - 8 - header_size)
            if pdf.tell() + header_size != boundary - 8 or len(rgb) <= 8:
                raise ValueError("compressed image must cross its 64 KiB range boundary")
            stream(number, rgb, rgb_fields)
            stream(number + 1, alpha, f"{fields} /ColorSpace /DeviceGray")

        pdf.write(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")
        dictionary(1, "/Type /Catalog /Pages 2 0 R")
        dictionary(2, "/Type /Pages /Count 4 /Kids [3 0 R 4 0 R 5 0 R 6 0 R]")
        for number in range(3, 7):
            resources = {3: "/XObject << /Scan 10 0 R >>", 6: "/XObject << /Scan 12 0 R >>"}
            content = {3: 7, 4: 8, 5: 8, 6: 9}
            dictionary(number, f"/Type /Page /Parent 2 0 R /MediaBox [{PAGE}]"
                               f" /Resources << {resources.get(number, '')} >> /Contents {content[number]} 0 R")
        stream(7, PAINT)
        stream(8, b"0.38 0.40 0.49 rg 24 24 492 672 re f\n")
        stream(9, PAINT)
        compressed_image(10, 14, 10 * MIB, (218, 47, 105), 23)
        compressed_image(12, 15, 20 * MIB, (29, 181, 153), 71)
        pad(16, 25 * MIB)
        xref = pdf.tell()
        pdf.write(f"xref\n0 {len(offsets) + 1}\n0000000000 65535 f \n".encode("ascii"))
        for number in range(1, len(offsets) + 1):
            pdf.write(f"{offsets[number]:010d} 00000 n \n".encode("ascii"))
        pdf.write(f"trailer\n<< /Size {len(offsets) + 1} /Root 1 0 R >>\n"
                  f"startxref\n{xref}\n%%EOF\n".encode("ascii"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    write_pdf(parser.parse_args().output)
