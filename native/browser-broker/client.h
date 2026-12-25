#ifndef CATE_BROWSER_BROKER_CLIENT_H
#define CATE_BROWSER_BROKER_CLIENT_H

#include <IOSurface/IOSurfaceRef.h>
#include <stdbool.h>
#include <stdint.h>
#include <sys/types.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct CateBrowserBrokerClient CateBrowserBrokerClient;
enum { CATE_BROWSER_DIAL_TOKEN_BYTES = 32 };

typedef struct {
    pid_t pid;
    int input_fd;
    int output_fd;
    int diagnostics_fd;
    int events_fd;
} CateBrowserLaunch;

typedef struct {
    int exit_code;
    int signal;
} CateBrowserExit;

typedef struct {
    IOSurfaceRef surface;
    uint64_t sequence;
    uint32_t width;
    uint32_t height;
    uint32_t bytes_per_row;
    uint32_t pixel_format;
} CateBrowserFrame;

typedef void (*CateBrowserLaunchCallback)(void *context, int error, CateBrowserLaunch launch);
typedef void (*CateBrowserExitCallback)(void *context, int error, CateBrowserExit exit_status);
typedef void (*CateBrowserStatusCallback)(void *context, int error);
typedef void (*CateBrowserFrameCallback)(void *context, int error, CateBrowserFrame frame);

// Create only in the correctly signed Cate app. May perform local signature checks.
int cate_browser_broker_client_create(CateBrowserBrokerClient **client);
// End the connection. Pending callbacks still complete exactly once. This consumes client.
// Serialize destruction with calls that start operations on client.
void cate_browser_broker_client_destroy(CateBrowserBrokerClient *client);

// All paths are absolute UTF-8 and copied before returning. Optional asset paths may be NULL.
// Every accepted request completes once on a background queue; keep context alive until callback.
// On success the launch callback owns the four close-on-exec FDs. The host writes
// its error output to diagnostics_fd; drain it so the host never blocks. events_fd
// carries the big-endian 64-bit slot of each page that has something new.
// direct_network: pages use this device's network themselves instead of the dial port.
// Surface hosts need a nonzero dial port and a 32-byte token, copied before returning.
// For ordinary hosts use port zero and a NULL token.
void cate_browser_broker_launch(CateBrowserBrokerClient *client, const char *profile,
                               const char *pdf_assets, const char *diagram_assets, bool surface_probe,
                               bool direct_network, uint16_t dial_port,
                               const uint8_t dial_token[CATE_BROWSER_DIAL_TOKEN_BYTES],
                               CateBrowserLaunchCallback callback, void *context);
void cate_browser_broker_wait(CateBrowserBrokerClient *client,
                             CateBrowserExitCallback callback, void *context);
void cate_browser_broker_terminate(CateBrowserBrokerClient *client,
                                  CateBrowserStatusCallback callback, void *context);
// Read only after the ordinary browser control returned this exact nonzero sequence.
// On success the callback owns a retained IOSurface and must eventually CFRelease it.
void cate_browser_broker_receive_frame(CateBrowserBrokerClient *client, uint64_t sequence,
                                      uint32_t width, uint32_t height,
                                      CateBrowserFrameCallback callback, void *context);

#ifdef __cplusplus
}
#endif
#endif
