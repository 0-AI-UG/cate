#ifndef CATE_BROWSER_HOST_H
#define CATE_BROWSER_HOST_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// Call each function on the main thread.

// Makes the process an application that never shows itself, with the event
// handling Chromium asks for, and gives it a pasteboard of its own.
void cate_host_prepare(void);

// The text on the host's own pasteboard. Returns its length in bytes, or -1
// for none, and copies at most `capacity` bytes.
int64_t cate_host_pasteboard_read(uint8_t *text, size_t capacity);
// Replaces what is on the host's own pasteboard. NULL empties it.
void cate_host_pasteboard_write(const uint8_t *text, size_t length);
int64_t cate_host_pasteboard_changes(void);

// The pictures of one page. The page draws into one while the desktop still
// reads another.
typedef struct CateHostPictures CateHostPictures;
CateHostPictures *cate_host_pictures_create(void);
void cate_host_pictures_destroy(CateHostPictures *pictures);
// Copies the top left `width` by `height` pixels of an IOSurface on the GPU and
// waits until they are there. Chromium reuses the source after this returns.
bool cate_host_pictures_copy(CateHostPictures *pictures, void *source, uint32_t width,
                             uint32_t height);
// Puts the newest picture of `above` on the newest of `pictures`, with its top
// left corner there. What lies outside is cut off.
void cate_host_pictures_cover(CateHostPictures *pictures, const CateHostPictures *above, int32_t x,
                              int32_t y);
// Hands the newest picture to the desktop and keeps it unchanged until the
// release. False when there is none or the desktop has gone.
bool cate_host_pictures_publish(CateHostPictures *pictures, uint64_t sequence);
void cate_host_pictures_release(CateHostPictures *pictures);

#endif
