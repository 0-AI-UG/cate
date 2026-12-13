#import <xpc/xpc.h>
#include <fcntl.h>
#include <limits.h>
#include <ctype.h>
#include <poll.h>
#include "launch-config.h"

#define main standalone_surface_fixture_main
#include "../iosurface_mach.m"
#undef main

enum LaunchCase { OrdinaryLaunch, SeedStorage, ReopenStorage, IsolatedStorage };

#ifdef IS_BROKER
static dispatch_queue_t launch_queue;

static pid_t spawn_host(const char *path, char *const args[], mach_port_t endpoint,
                        int child_input, int child_output, char *const environment[]) {
    posix_spawn_file_actions_t actions;
    require(posix_spawn_file_actions_init(&actions) == 0 &&
                posix_spawn_file_actions_adddup2(&actions, child_input, STDIN_FILENO) == 0 &&
                posix_spawn_file_actions_adddup2(&actions, child_output, STDOUT_FILENO) == 0,
            "set private child pipes");
    mach_port_array_t ports;
    mach_msg_type_number_t count;
    mach_ok(mach_ports_lookup(mach_task_self(), &ports, &count), "look up broker slots");
    require(count == MACH_PORTS_SLOTS_USED && ports[SERVICE_SLOT] == MACH_PORT_NULL,
            "broker service slot vacant");
    ports[SERVICE_SLOT] = endpoint;
    mach_ok(mach_ports_register(mach_task_self(), ports, count), "register broker-only slot");
    pid_t child = 0;
    int spawned = posix_spawn(&child, path, &actions, NULL, args, environment);
    ports[SERVICE_SLOT] = MACH_PORT_NULL;
    mach_ok(mach_ports_register(mach_task_self(), ports, count), "restore broker-only slot");
    for (mach_msg_type_number_t index = 0; index < count; index++) {
        if (MACH_PORT_VALID(ports[index])) {
            mach_ok(mach_port_deallocate(mach_task_self(), ports[index]), "release broker slot copy");
        }
    }
    mach_ok(vm_deallocate(mach_task_self(), (vm_address_t)ports, sizeof(*ports) * count),
            "release broker slot list");
    posix_spawn_file_actions_destroy(&actions);
    require(spawned == 0 && child > 0, "spawn exact bundled-fixture or candidate host");
    return child;
}

static void private_pipe(int fds[2]) {
    require(pipe(fds) == 0 && fds[0] > STDERR_FILENO && fds[1] > STDERR_FILENO &&
                fcntl(fds[0], F_SETFD, FD_CLOEXEC) == 0 &&
                fcntl(fds[1], F_SETFD, FD_CLOEXEC) == 0,
            "create close-on-exec pipe");
}

static void connection_handler(xpc_connection_t peer) {
    require(xpc_connection_set_peer_code_signing_requirement(peer, "identifier \"" APP_ID "\"") == 0,
            "require signed fixture app peer");
    xpc_connection_set_target_queue(peer, launch_queue);
    __block bool launched = false;
    __block bool exited = false;
    xpc_connection_set_event_handler(peer, ^(xpc_object_t request) {
        if (xpc_get_type(request) != XPC_TYPE_DICTIONARY) {
            return;
        }
        const char *op = xpc_dictionary_get_string(request, "op");
        require(op != NULL, "read broker operation");
        xpc_object_t reply = xpc_dictionary_create_reply(request);
        require(reply != NULL, "create broker reply");
        if (strcmp(op, "wait") == 0) {
            xpc_dictionary_set_bool(reply, "exited", exited);
            xpc_connection_send_message(peer, reply);
            return;
        }
        require(!launched && strcmp(op, "launch") == 0, "admit one host per connection");
        launched = true;
        mach_port_t endpoint = xpc_dictionary_copy_mach_send(request, "private-endpoint");
        require(MACH_PORT_VALID(endpoint), "receive private endpoint");
        bool candidate = xpc_dictionary_get_bool(request, "candidate");
        require(!candidate || HOST_PATH[0] == '/', "candidate supplied at fixture build time");
        bool routed = candidate && CHECK_ROUTED_FRAMES;
        bool isolated = xpc_dictionary_get_bool(request, "isolated-storage");
        require(!isolated || (routed && CHECK_WEBSITE_STORAGE && ISOLATED_PROFILE_PATH[0] == '/'),
                "storage witness uses its separate fixed private profile");
        char *profile = isolated ? ISOLATED_PROFILE_PATH : PROFILE_PATH;
        char *synthetic_args[] = {SYNTHETIC_PATH, "--producer", NULL};
        char *candidate_args[] = {HOST_PATH, "--profile", profile,
                                  routed ? "--page-surfaces" : "--surface-probe",
                                  CHECK_PDF_FRAMES ? "--pdf-assets" : NULL,
                                  PDF_STAGE_PATH, NULL};
        char port[sizeof("CATE_PAGE_DIAL_PORT=") + 5];
        char token[sizeof("CATE_PAGE_DIAL_TOKEN=") + 64];
        char *environment[3] = {NULL};
        if (routed) {
            const char *dial_port = xpc_dictionary_get_string(request, "dial-port");
            const char *dial_token = xpc_dictionary_get_string(request, "dial-token");
            require(dial_port && dial_token && strlen(dial_token) == 64,
                    "routed fixture has its private dial endpoint");
            int written = snprintf(port, sizeof(port), "CATE_PAGE_DIAL_PORT=%s", dial_port);
            require(written > 0 && (size_t)written < sizeof(port), "copy dial port");
            written = snprintf(token, sizeof(token), "CATE_PAGE_DIAL_TOKEN=%s", dial_token);
            require(written > 0 && (size_t)written < sizeof(token), "copy dial token");
            environment[0] = port;
            environment[1] = token;
        }
        int input[2], output[2];
        private_pipe(input);
        private_pipe(output);
        pid_t child = candidate
            ? spawn_host(HOST_PATH, candidate_args, endpoint, input[0], output[1], environment)
            : spawn_host(SYNTHETIC_PATH, synthetic_args, endpoint, input[0], output[1], environment);
        mach_ok(mach_port_deallocate(mach_task_self(), endpoint), "release broker send right");
        close(input[0]);
        close(output[1]);
        xpc_dictionary_set_uint64(reply, "host-pid", child);
        xpc_dictionary_set_fd(reply, "stdin", input[1]);
        xpc_dictionary_set_fd(reply, "stdout", output[0]);
        xpc_connection_send_message(peer, reply);
        // The reply owns a duplicate of the writer. Release it before waiting for EOF.
        reply = nil;
        close(input[1]);
        close(output[0]);
        int status = 0;
        require(waitpid(child, &status, 0) == child, "reap broker-launched host");
        exited = WIFEXITED(status) && WEXITSTATUS(status) == 0;
    });
    xpc_connection_activate(peer);
}

int main(void) {
    launch_queue = dispatch_queue_create("cate.surface.fixture.launch", DISPATCH_QUEUE_SERIAL);
    xpc_main(connection_handler);
}

#else
enum { HostReplyMs = 25000 };

static void write_request(int fd, const void *data, size_t length) {
    require(write(fd, data, length) == (ssize_t)length, "write private host request");
}

static void read_reply(int fd, void *data, size_t length) {
    size_t offset = 0;
    while (offset < length) {
        struct pollfd readable = {.fd = fd, .events = POLLIN};
        require(poll(&readable, 1, HostReplyMs) == 1, "wait for bounded host reply");
        ssize_t size = read(fd, (uint8_t *)data + offset, length - offset);
        require(size > 0, "read private host reply");
        offset += (size_t)size;
    }
}

static void servo_samples(IOSurfaceRef surface, uint8_t left[4], uint8_t right[4]) {
    require(IOSurfaceGetWidth(surface) == Width && IOSurfaceGetHeight(surface) == Height &&
                IOSurfaceGetPixelFormat(surface) == kCVPixelFormatType_32BGRA,
            "accept exact Servo surface size and BGRA format");
    id<MTLDevice> device = MTLCreateSystemDefaultDevice();
    require(device != nil, "open Metal device");
    MTLTextureDescriptor *descriptor =
        [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm
                                                           width:Width height:Height mipmapped:NO];
    descriptor.storageMode = MTLStorageModeShared;
    id<MTLTexture> texture = [device newTextureWithDescriptor:descriptor iosurface:surface plane:0];
    id<MTLBuffer> witness = [device newBufferWithLength:RowBytes * Height
                                              options:MTLResourceStorageModeShared];
    id<MTLCommandQueue> queue = [device newCommandQueue];
    id<MTLCommandBuffer> transfer = [queue commandBuffer];
    id<MTLBlitCommandEncoder> blit = [transfer blitCommandEncoder];
    require(texture && witness && blit, "wrap actual Servo IOSurface in Metal");
    [blit copyFromTexture:texture sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0, 0, 0)
               sourceSize:MTLSizeMake(Width, Height, 1) toBuffer:witness destinationOffset:0
        destinationBytesPerRow:RowBytes destinationBytesPerImage:RowBytes * Height];
    [blit endEncoding];
    [transfer commit];
    [transfer waitUntilCompleted];
    require(transfer.status == MTLCommandBufferStatusCompleted, "Metal readback of shared Servo surface");
    const uint8_t *pixels = witness.contents;
    memcpy(left, pixels + 32 * RowBytes + 16 * 4, 4);
    memcpy(right, pixels + 32 * RowBytes + 48 * 4, 4);
}

static bool servo_color_order(IOSurfaceRef surface, bool report_samples) {
    uint8_t left[4], right[4];
    servo_samples(surface, left, right);
    const uint8_t left_bgra[] = {187, 103, 29, 255};
    const uint8_t right_bgra[] = {43, 169, 241, 255};
    if (report_samples) {
        fprintf(stderr, "Servo Metal RGBA samples: [%u, %u, %u, %u] and [%u, %u, %u, %u]\n",
                left[2], left[1], left[0], left[3], right[2], right[1], right[0], right[3]);
    }
    bool first = memcmp(left, left_bgra, 4) == 0 && memcmp(right, right_bgra, 4) == 0;
    bool second = memcmp(left, right_bgra, 4) == 0 && memcmp(right, left_bgra, 4) == 0;
    require(first || second,
            "the actual Servo WebView's two samples match in Metal");
    return second;
}

static void servo_witness(IOSurfaceRef surface, bool swapped) {
    require(servo_color_order(surface, true) == swapped,
            "Servo samples are in the requested color order");
}

static void probe_request(int input, int output, const uint8_t *request,
                          size_t length, uint8_t expected) {
    uint8_t reply;
    write_request(input, request, length);
    read_reply(output, &reply, sizeof(reply));
    require(reply == expected, "expected exact probe frame status");
}

static void release_frame(int input, int output, uint8_t sequence, uint8_t expected) {
    const uint8_t request[9] = {10, 0, 0, 0, 0, 0, 0, 0, sequence};
    probe_request(input, output, request, sizeof(request), expected);
}

static IOSurfaceRef import_surface(mach_port_t endpoint, pid_t producer, uint8_t sequence) {
    ReceiveBuffer frame = {0};
    size_t length = sizeof(PortMessage) + (sequence ? sizeof(uint64_t) : 0);
    receive(&frame, endpoint, sequence ? 4 : PublishSurface, length, producer);
    if (sequence) {
        const uint8_t expected[] = {0, 0, 0, 0, 0, 0, 0, sequence};
        require(memcmp(frame.bytes + sizeof(PortMessage), expected, sizeof(expected)) == 0,
                "Mach surface sequence agrees with the control pipe");
    }
    mach_port_t right = received_right(&frame);
    IOSurfaceRef surface = IOSurfaceLookupFromMachPort(right);
    require(surface != NULL, "import endpoint-authenticated native surface");
    mach_ok(mach_port_deallocate(mach_task_self(), right), "release imported send right");
    return surface;
}

static void read_frame_sequence(int output, uint8_t sequence) {
    const uint8_t expected[] = {0, 0, 0, 0, 0, 0, 0, sequence};
    uint8_t received[sizeof(expected)];
    read_reply(output, received, sizeof(received));
    require(memcmp(received, expected, sizeof(received)) == 0, "monotonic frame sequence");
}

static IOSurfaceRef pull_frame(int input, int output, mach_port_t endpoint,
                               pid_t producer, uint8_t sequence) {
    const uint8_t pull = 9;
    probe_request(input, output, &pull, sizeof(pull), 0);
    read_frame_sequence(output, sequence);
    return import_surface(endpoint, producer, sequence);
}

enum {
    PageSnapshot = 11,
    PageChange = 12,
    PageScroll = 13,
    PageClick = 14,
    PageAdopt = 15,
    PageKey = 16,
    OpenPdf = 2,
    ClosePdf = 4,
    PdfSnapshot = 17,
    PdfChange = 18,
    OpenPageSlot = 19,
    SelectPageSlot = 20,
    RetirePageSlot = 21,
    PageReload = 22,
    PageHistory = 27,
    PageTraverse = 28,
    PageForceReload = 30,
    PagePointer = 33,
    PageControls = 34,
    AnswerPageDialog = 35,
    AnswerPageFiles = 36,
    SetPageZoom = 29,
    EvaluatePageScript = 31,
    PageSlotBytes = 8,
    PdfRenderer = 9,
    PageSlotsRenderer = 10,
    PageSlotsPdfRenderer = 11,
    PageSlotsReloadRenderer = 12,
    PageSlotsPdfReloadRenderer = 13,
    PageSlotsControlsRenderer = 14,
    PageSlotsPdfControlsRenderer = 15,
    PdfTokenBytes = 43,
    PdfWidth = 900,
    PdfHeight = 700,
    UnchangedPage = 4,
    PendingNavigation = 5,
    DocumentLoaded = 6,
    DocumentTitle = 7,
    PageHistoryRenderer = 7,
    PageTitlesRenderer = 8,
};

_Static_assert(MAX_BROWSER_URL_BYTES <= UINT16_MAX, "the page URL length fits on the wire");
_Static_assert(MAX_BROWSER_TITLE_BYTES <= UINT16_MAX, "the page title length fits on the wire");

static uint8_t renderer_status(int input, int output) {
    const uint8_t query_renderer = 1;
    uint8_t status;
    write_request(input, &query_renderer, sizeof(query_renderer));
    read_reply(output, &status, sizeof(status));
    return status;
}

static bool renderer_has_reload(uint8_t renderer) {
    return renderer == PageSlotsReloadRenderer || renderer == PageSlotsPdfReloadRenderer ||
           renderer == PageSlotsControlsRenderer || renderer == PageSlotsPdfControlsRenderer;
}

static bool renderer_has_slots(uint8_t renderer) {
    return renderer == PageSlotsRenderer || renderer == PageSlotsPdfRenderer ||
           renderer_has_reload(renderer);
}

static bool renderer_supports_page(uint8_t renderer, uint8_t minimum) {
    return (renderer >= minimum && renderer <= PageTitlesRenderer) || renderer_has_slots(renderer);
}

static uint64_t open_page_slot(int input, int output) {
    const uint8_t opcode = OpenPageSlot;
    uint8_t bytes[PageSlotBytes];
    probe_request(input, output, &opcode, sizeof(opcode), 0);
    read_reply(output, bytes, sizeof(bytes));
    uint64_t slot = 0;
    for (size_t index = 0; index < sizeof(bytes); index++) {
        slot = (slot << 8) | bytes[index];
    }
    require(slot != 0, "open returns a nonzero page slot");
    return slot;
}

static uint8_t page_slot_status(int input, int output, uint8_t opcode, uint64_t slot) {
    uint8_t request[1 + PageSlotBytes] = {opcode};
    for (size_t index = PageSlotBytes; index > 0; index--) {
        request[index] = (uint8_t)slot;
        slot >>= 8;
    }
    uint8_t status;
    write_request(input, request, sizeof(request));
    read_reply(output, &status, sizeof(status));
    return status;
}

static void page_slot_request(int input, int output, uint8_t opcode, uint64_t slot,
                              uint8_t expected) {
    require(page_slot_status(input, output, opcode, slot) == expected, "exact page slot status");
}

static uint8_t frame_status(int input, int output, const char *target, uint64_t generation,
                            uint16_t width, uint16_t height, uint8_t opcode) {
    uint8_t request[15 + MAX_BROWSER_URL_BYTES] = {opcode};
    size_t length = strlen(target);
    require(length > 0 && length <= sizeof(request) - 15, "bounded frame target");
    for (size_t index = 8; index > 0; index--) {
        request[index] = (uint8_t)generation;
        generation >>= 8;
    }
    request[9] = width >> 8;
    request[10] = width & 255;
    request[11] = height >> 8;
    request[12] = height & 255;
    request[13] = (uint8_t)(length >> 8);
    request[14] = (uint8_t)length;
    memcpy(request + 15, target, length);
    uint8_t status;
    write_request(input, request, 15 + length);
    read_reply(output, &status, sizeof(status));
    return status;
}

static uint8_t routed_status(int input, int output, const char *url, uint64_t generation,
                             uint8_t opcode) {
    return frame_status(input, output, url, generation, Width, Height, opcode);
}

static void routed_request(int input, int output, const char *url, uint64_t generation,
                           uint8_t expected) {
    require(routed_status(input, output, url, generation, PageSnapshot) == expected,
            "expected exact routed page frame status");
}

static IOSurfaceRef read_routed_frame(int output, mach_port_t endpoint, pid_t producer,
                                      uint8_t sequence, uint8_t status, const char *title) {
    require(status == 0 || status == DocumentLoaded || status == DocumentTitle,
            "expected a successful routed frame status");
    read_frame_sequence(output, sequence);
    if (status == DocumentTitle) {
        uint8_t length_bytes[2];
        read_reply(output, length_bytes, sizeof(length_bytes));
        size_t length = ((size_t)length_bytes[0] << 8) | length_bytes[1];
        char received[MAX_BROWSER_TITLE_BYTES];
        require(length <= sizeof(received), "bounded routed title length");
        read_reply(output, received, length);
        require([[NSString alloc] initWithBytes:received length:length encoding:NSUTF8StringEncoding] != nil,
                "routed title is valid UTF-8");
        require(title == NULL || (length == strlen(title) && memcmp(received, title, length) == 0),
                "routed frame includes its exact document title");
    } else {
        require(title == NULL, "the routed frame contains its title receipt");
    }
    return import_surface(endpoint, producer, sequence);
}

static IOSurfaceRef pull_routed_frame(int input, int output, mach_port_t endpoint, pid_t producer,
                                      const char *url, uint64_t generation, uint8_t sequence,
                                      const char *title) {
    uint8_t status = routed_status(input, output, url, generation, PageSnapshot);
    require(!CHECK_HISTORY || status == DocumentLoaded || status == DocumentTitle,
            "routed frame includes a successful main document");
    return read_routed_frame(output, endpoint, producer, sequence, status, title);
}

static void wait_for_routed_colors(int input, int output, mach_port_t endpoint, pid_t producer,
                                   const char *url, uint8_t *sequence, const uint8_t expected_left[4],
                                   const uint8_t expected_right[4], const char *failure) {
    for (int attempt = 0; attempt < 40; attempt++) {
        uint8_t status = routed_status(input, output, url, 1, attempt ? PageChange : PageSnapshot);
        if (status == UnchangedPage) {
            usleep(100000);
            continue;
        }
        ++(*sequence);
        IOSurfaceRef surface = read_routed_frame(output, endpoint, producer, *sequence, status, NULL);
        uint8_t left[4], right[4];
        servo_samples(surface, left, right);
        release_frame(input, output, *sequence, 0);
        CFRelease(surface);
        if (memcmp(left, expected_left, sizeof(left)) == 0 &&
            memcmp(right, expected_right, sizeof(right)) == 0) {
            return;
        }
    }
    require(false, failure);
}

static void check_force_reload(int input, int output, mach_port_t endpoint, pid_t producer) {
    require(renderer_has_reload(renderer_status(input, output)), "renderer supports Force Reload");
    const uint64_t slot = open_page_slot(input, output);
    page_slot_request(input, output, SelectPageSlot, slot, 0);
    IOSurfaceRef first = pull_routed_frame(input, output, endpoint, producer, ROUTED_FIRST_URL,
                                          1, 1, NULL);
    servo_witness(first, false);
    release_frame(input, output, 1, 0);
    CFRelease(first);

    const uint8_t reload[] = {PageReload, 0, 0, 0, 0, 0, 0, 0, 1};
    probe_request(input, output, reload, sizeof(reload), 0);
    IOSurfaceRef cached = pull_routed_frame(input, output, endpoint, producer, ROUTED_FIRST_URL,
                                           1, 2, NULL);
    servo_witness(cached, false);
    release_frame(input, output, 2, 0);
    CFRelease(cached);

    const uint8_t force[] = {PageForceReload, 0, 0, 0, 0, 0, 0, 0, 1};
    probe_request(input, output, force, sizeof(force), 0);
    uint8_t sequence = 2;
    const uint8_t green[] = {109, 191, 85, 255};
    const uint8_t purple[] = {175, 69, 162, 255};
    wait_for_routed_colors(input, output, endpoint, producer, ROUTED_FIRST_URL, &sequence,
                           green, purple, "Force Reload shows fresh origin pixels at the same admitted navigation");
    puts("Ordinary Reload used the cached page and Force Reload painted the fresh one.");
}

static NSDictionary *page_controls(int input, int output, bool clear) {
    const uint8_t query[] = {PageControls, 0, 0, 0, 0, 0, 0, 0, 1, clear};
    probe_request(input, output, query, sizeof(query), 0);
    uint32_t length;
    read_reply(output, &length, sizeof(length));
    length = ntohl(length);
    require(length > 0 && length <= 65536, "bounded controls response");
    NSMutableData *data = [NSMutableData dataWithLength:length];
    read_reply(output, data.mutableBytes, length);
    id json = [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL];
    require([json isKindOfClass:[NSDictionary class]], "controls response is a JSON object");
    return json;
}

static void wait_for_control(int input, int output, NSString *kind, NSString *message) {
    for (int attempt = 0; attempt < 30; attempt++) {
        NSDictionary *controls = page_controls(input, output, false);
        if (kind) {
            id control = controls[@"control"];
            if ([control isKindOfClass:[NSDictionary class]] &&
                [control[@"kind"] isEqual:kind] &&
                (!message || [control[@"message"] isEqual:message])) {
                return;
            }
        } else {
            for (NSDictionary *entry in controls[@"console"]) {
                if ([entry[@"text"] isEqual:message]) {
                    return;
                }
            }
        }
        usleep(100000);
    }
    fprintf(stderr, "Expected Browser control %s and message %s\n", kind.UTF8String ?: "",
            message.UTF8String ?: "");
    fprintf(stderr, "Last controls: %s\n", page_controls(input, output, false).description.UTF8String);
    require(false, "routed Browser page control arrived");
}

static void page_pointer(int input, int output, uint8_t x, uint8_t event) {
    const uint8_t pointer[] = {PagePointer, 0, 0, 0, 0, 0, 0, 0, 1, 0, x, 0, 32, event};
    probe_request(input, output, pointer, sizeof(pointer), 0);
}

/* Runs `script` in the first routed page and returns its JSON result. */
static NSString *evaluate_page(int input, int output, const char *script) {
    const uint32_t length = htonl((uint32_t)strlen(script));
    uint8_t header[13] = {EvaluatePageScript, 0, 0, 0, 0, 0, 0, 0, 1};
    memcpy(header + 9, &length, sizeof(length));
    write_request(input, header, sizeof(header));
    probe_request(input, output, (const uint8_t *)script, strlen(script), 0);
    uint32_t size;
    read_reply(output, &size, sizeof(size));
    size = ntohl(size);
    require(size < 4096, "bounded script result");
    NSMutableData *json = [NSMutableData dataWithLength:size];
    read_reply(output, json.mutableBytes, size);
    return [[NSString alloc] initWithData:json encoding:NSUTF8StringEncoding];
}

/* The page sees its zoom in thousandths after frames that ask for changes only. */
static void check_page_zoom(int input, int output, mach_port_t endpoint, pid_t producer,
                            uint16_t zoom, uint8_t *sequence, NSString *expected) {
    const uint8_t request[] = {SetPageZoom, 0, 0, 0, 0, 0, 0, 0, 1, zoom >> 8, zoom & 255};
    probe_request(input, output, request, sizeof(request), 0);
    NSString *seen = nil;
    for (int attempt = 0; attempt < 40 && ![seen isEqual:expected]; attempt++) {
        uint8_t status = routed_status(input, output, ROUTED_FIRST_URL, 1, PageChange);
        if (status != UnchangedPage) {
            CFRelease(read_routed_frame(output, endpoint, producer, ++(*sequence), status, NULL));
            release_frame(input, output, *sequence, 0);
        }
        seen = evaluate_page(input, output, "[innerWidth, devicePixelRatio]");
        usleep(50000);
    }
    printf("Page zoom %u: %s\n", (unsigned)zoom, seen.UTF8String);
    require([seen isEqual:expected], "the page sees its new width and pixel ratio");
}

static void check_page_controls(int input, int output, mach_port_t endpoint, pid_t producer) {
    uint8_t renderer = renderer_status(input, output);
    require(renderer == PageSlotsControlsRenderer || renderer == PageSlotsPdfControlsRenderer,
            "renderer supports page controls");
    const uint64_t slot = open_page_slot(input, output);
    page_slot_request(input, output, SelectPageSlot, slot, 0);
    IOSurfaceRef first = pull_routed_frame(input, output, endpoint, producer, ROUTED_FIRST_URL,
                                          1, 1, NULL);
    servo_witness(first, false);
    release_frame(input, output, 1, 0);
    CFRelease(first);

    wait_for_control(input, output, nil, @"fixture script ready");
    page_pointer(input, output, 24, 0);
    wait_for_control(input, output, nil, @"fixture pointer arrived");
    page_pointer(input, output, 24, 1);
    page_pointer(input, output, 24, 2);
    wait_for_control(input, output, @"confirm", @"fixture confirmation");
    const uint8_t accept[] = {AnswerPageDialog, 0, 0, 0, 0, 0, 0, 0, 1, 1, 255, 255, 255, 255};
    probe_request(input, output, accept, sizeof(accept), 0);
    wait_for_control(input, output, nil, @"fixture dialog accepted");
    NSArray *messages = page_controls(input, output, true)[@"console"];
    require(messages.count >= 2 && [page_controls(input, output, false)[@"console"] count] == 0,
            "read-and-clear forgets the console entries");

    page_pointer(input, output, 40, 0);
    page_pointer(input, output, 40, 1);
    page_pointer(input, output, 40, 2);
    wait_for_control(input, output, @"files", nil);
    const char file[] = "proof.txt";
    const char bytes[] = "routed bytes";
    const uint8_t offer[] = {AnswerPageFiles, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, sizeof(file) - 1};
    const uint8_t size[] = {0, 0, 0, sizeof(bytes) - 1};
    write_request(input, offer, sizeof(offer));
    write_request(input, file, sizeof(file) - 1);
    write_request(input, size, sizeof(size));
    probe_request(input, output, (const uint8_t *)bytes, sizeof(bytes) - 1, 0);
    wait_for_control(input, output, nil, @"fixture received exact file bytes");
    uint8_t sequence = 1;
    check_page_zoom(input, output, endpoint, producer, 2000, &sequence, @"[32.0,2.0]");
    check_page_zoom(input, output, endpoint, producer, 1000, &sequence, @"[64.0,1.0]");
    puts("A live Servo page observed pointer input, confirmation, console clearing and exact chooser bytes.");
}

static void check_routed_pages(int input, int output, mach_port_t endpoint, pid_t producer) {
    uint8_t renderer = renderer_status(input, output);
    bool slots = renderer_has_slots(renderer);
    require(renderer_supports_page(renderer, 2), "routed renderer supports native surfaces");
    if (CHECK_HISTORY) {
        require(slots || renderer == PageTitlesRenderer ||
                    (!CHECK_TITLES && renderer == PageHistoryRenderer),
                "routed renderer supports document outcomes");
    }
    uint64_t first_slot = 0, second_slot = 0;
    uint64_t second_generation = slots ? 1 : 2;
    if (slots) {
        first_slot = open_page_slot(input, output);
        second_slot = open_page_slot(input, output);
        require(second_slot > first_slot, "each retained page slot has a fresh ID");
        page_slot_request(input, output, SelectPageSlot, first_slot, 0);
    }
    IOSurfaceRef first = pull_routed_frame(input, output, endpoint, producer, ROUTED_FIRST_URL,
                                            1, 1, CHECK_TITLES ? ROUTED_FIRST_TITLE : NULL);
    servo_witness(first, false);
    if (slots) {
        const uint8_t open = OpenPageSlot;
        probe_request(input, output, &open, sizeof(open), 2);
        page_slot_request(input, output, SelectPageSlot, second_slot, 2);
        page_slot_request(input, output, RetirePageSlot, first_slot, 2);
    }
    routed_request(input, output, ROUTED_SECOND_URL, second_generation, 2);
    release_frame(input, output, 2, 3);
    routed_request(input, output, ROUTED_SECOND_URL, second_generation, 2);
    release_frame(input, output, 1, 0);

    if (slots) {
        page_slot_request(input, output, SelectPageSlot, second_slot, 0);
    }
    IOSurfaceRef second = pull_routed_frame(input, output, endpoint, producer, ROUTED_SECOND_URL,
                                            second_generation, 2,
                                            CHECK_TITLES ? ROUTED_SECOND_TITLE : NULL);
    require(first != second, "routed frames have independently owned storage");
    servo_witness(second, true);
    servo_witness(first, false);
    release_frame(input, output, 1, 3);
    release_frame(input, output, 2, 0);
    release_frame(input, output, 2, 3);
    require(routed_status(input, output, ROUTED_FIRST_URL, second_generation, PageSnapshot) == 3,
            "active generation cannot be reassigned to a different URL");
    if (slots) {
        page_slot_request(input, output, SelectPageSlot, first_slot, 0);
        IOSurfaceRef retained = pull_routed_frame(input, output, endpoint, producer, ROUTED_FIRST_URL,
                                                  1, 3, CHECK_TITLES ? ROUTED_FIRST_TITLE : NULL);
        require(!servo_color_order(retained, false), "reselected page still has its original pixels");
        release_frame(input, output, 3, 0);
        CFRelease(retained);

        if (renderer_has_reload(renderer)) {
            const uint8_t reload[] = {PageReload, 0, 0, 0, 0, 0, 0, 0, 1};
            probe_request(input, output, reload, sizeof(reload), 0);
            IOSurfaceRef reloaded = pull_routed_frame(input, output, endpoint, producer,
                                                    ROUTED_FIRST_URL, 1, 4,
                                                    CHECK_TITLES ? ROUTED_FIRST_TITLE : NULL);
            uint8_t left[4], right[4];
            servo_samples(reloaded, left, right);
            const uint8_t reload_left[] = {109, 191, 85, 255};
            const uint8_t reload_right[] = {175, 69, 162, 255};
            require(memcmp(left, reload_left, sizeof(left)) == 0 &&
                        memcmp(right, reload_right, sizeof(right)) == 0,
                    "the same admitted generation shows the reloaded document's colors");
            release_frame(input, output, 4, 0);
            CFRelease(reloaded);
            puts(RELOAD_WITNESS);
        }

        page_slot_request(input, output, RetirePageSlot, first_slot, 0);
        page_slot_request(input, output, SelectPageSlot, first_slot, 3);
        page_slot_request(input, output, RetirePageSlot, first_slot, 3);
        require(routed_status(input, output, ROUTED_FIRST_URL, 1, PageChange) == 3,
                "retired selection cannot request a changed frame");
        page_slot_request(input, output, RetirePageSlot, second_slot, 0);
        puts("Servo retained two live page slots and refused a retired selection.");
    } else {
        require(routed_status(input, output, ROUTED_FIRST_URL, 1, PageChange) == 3,
                "retired generation cannot request a changed frame");
        puts("Retired generation and reassigned URL were refused before rendering.");
    }
    CFRelease(second);
    CFRelease(first);
    puts("Servo published both routed WebView pages; busy, stale release and retained pixels verified.");
    if (CHECK_HISTORY) {
        puts("Servo reported successful main documents on two routed frame receipts.");
    }
    if (CHECK_TITLES) {
        puts("Servo reported exact titles on two routed frame receipts.");
    }
}

static void open_paint_gate(void) {
    const char *text = getenv("CATE_FIXTURE_PAINT_GATE_FD");
    require(text != NULL, "the native fixture inherited the private paint gate");
    char *end;
    long descriptor = strtol(text, &end, 10);
    require(*text && *end == '\0' && descriptor > STDERR_FILENO && descriptor <= INT_MAX,
            "valid private paint gate descriptor");
    const uint8_t ready = 1;
    write_request((int)descriptor, &ready, sizeof(ready));
    close((int)descriptor);
}

static uint8_t check_unchanged(int input, int output, mach_port_t endpoint, pid_t producer,
                                uint8_t sequence) {
    for (int attempt = 0; attempt < 8; attempt++) {
        uint8_t status = routed_status(input, output, ROUTED_FIRST_URL, 1, PageChange);
        if (status == UnchangedPage) {
            return sequence;
        }
        // Compositor work can still publish an identical frame after navigation.
        IOSurfaceRef same = read_routed_frame(output, endpoint, producer, ++sequence, status, NULL);
        servo_witness(same, false);
        release_frame(input, output, sequence, 0);
        CFRelease(same);
    }
    require(false, "unchanged page reports status 4 before any accepted input");
    return sequence;
}

static uint8_t wait_for_document_ack(int input, int output, mach_port_t endpoint, pid_t producer,
                                     uint8_t sequence, const char *name, bool release_paint,
                                     bool changed) {
    const char *text = getenv(name);
    if (text == NULL) {
        return sequence;
    }
    char *end;
    long descriptor = strtol(text, &end, 10);
    require(*text && *end == '\0' && descriptor > STDERR_FILENO && descriptor <= INT_MAX,
            "valid private driver acknowledgement descriptor");
    if (release_paint) {
        open_paint_gate();
    }
    struct pollfd readable = {.fd = (int)descriptor, .events = POLLIN};
    for (int attempt = 0; attempt < 40; attempt++) {
        if (poll(&readable, 1, 50) == 1) {
            uint8_t ready = 0;
            read_reply((int)descriptor, &ready, sizeof(ready));
            close((int)descriptor);
            require(ready == 1, "the current document sent its acknowledgement");
            return sequence;
        }
        uint8_t status = routed_status(input, output, ROUTED_FIRST_URL, 1, PageChange);
        if (status != UnchangedPage) {
            IOSurfaceRef frame = read_routed_frame(output, endpoint, producer, ++sequence, status, NULL);
            servo_witness(frame, changed);
            release_frame(input, output, sequence, 0);
            CFRelease(frame);
        }
    }
    require(false, "the current document did not acknowledge the driver");
    return sequence;
}

static void check_changed_paint(int input, int output, mach_port_t endpoint, pid_t producer) {
    uint8_t renderer = renderer_status(input, output);
    require(renderer_supports_page(renderer, 2),
            "routed renderer supports native surfaces");
    uint8_t sequence = 1;
    IOSurfaceRef first = pull_routed_frame(input, output, endpoint, producer, ROUTED_FIRST_URL,
                                            1, sequence, NULL);
    servo_witness(first, false);
    release_frame(input, output, sequence, 0);

    sequence = check_unchanged(input, output, endpoint, producer, sequence);
    puts("Servo returned status 4 while the routed page was unchanged.");
    open_paint_gate();

    bool changed = false;
    for (int attempt = 0; attempt < 40; attempt++) {
        uint8_t status = routed_status(input, output, ROUTED_FIRST_URL, 1, PageChange);
        if (status == UnchangedPage) {
            usleep(100000);
            continue;
        }
        IOSurfaceRef next = read_routed_frame(output, endpoint, producer, ++sequence, status, NULL);
        require(first != next, "same-page paints have independently owned storage");
        changed = servo_color_order(next, true);
        release_frame(input, output, sequence, 0);
        CFRelease(next);
        if (changed) {
            break;
        }
    }
    require(changed, "the gated DOM mutation produces fresh pixels on the same page");
    servo_witness(first, false);
    printf("Servo published changed routed pixels at frame %u without navigating; frame 1 retained.\n",
           sequence);
    IOSurfaceRef snapshot = pull_routed_frame(input, output, endpoint, producer, ROUTED_FIRST_URL,
                                               1, ++sequence, NULL);
    servo_witness(snapshot, true);
    release_frame(input, output, sequence, 0);
    CFRelease(snapshot);
    CFRelease(first);
    puts("A fresh snapshot returned the current routed pixels without revisiting the page.");
}

static void scroll_request(int input, int output, uint8_t generation, uint16_t x,
                           uint32_t delta_y, uint8_t expected) {
    const uint8_t request[] = {
        PageScroll, 0, 0, 0, 0, 0, 0, 0, generation,
        (uint8_t)(x >> 8), (uint8_t)x, 0, 32,
        0, 0, 0, 0,
        (uint8_t)(delta_y >> 24), (uint8_t)(delta_y >> 16),
        (uint8_t)(delta_y >> 8), (uint8_t)delta_y,
    };
    probe_request(input, output, request, sizeof(request), expected);
}

static uint8_t check_input_paint(int input, int output, mach_port_t endpoint, pid_t producer,
                                 const char *url, IOSurfaceRef first, uint8_t sequence,
                                 const char *expected) {
    bool changed = false;
    for (int attempt = 0; attempt < 40; attempt++) {
        uint8_t status = routed_status(input, output, url, 1, PageChange);
        if (status == UnchangedPage) {
            usleep(100000);
            continue;
        }
        IOSurfaceRef next = read_routed_frame(output, endpoint, producer, ++sequence, status, NULL);
        require(first != next, "input pixels have independently owned storage");
        changed = servo_color_order(next, true);
        release_frame(input, output, sequence, 0);
        CFRelease(next);
        if (changed) {
            break;
        }
    }
    require(changed, expected);
    servo_witness(first, false);
    return sequence;
}

static void check_scroll(int input, int output, mach_port_t endpoint, pid_t producer) {
    enum { Applied = 0, Busy = 2, Stale = 3 };
    uint8_t renderer = renderer_status(input, output);
    require(renderer_supports_page(renderer, 3), "routed renderer supports wheel input");
    uint8_t sequence = 1;
    IOSurfaceRef first = pull_routed_frame(input, output, endpoint, producer, ROUTED_FIRST_URL,
                                            1, sequence, NULL);
    servo_witness(first, false);

    scroll_request(input, output, 1, 32, 64, Busy);
    release_frame(input, output, sequence, Applied);
    scroll_request(input, output, 2, 32, 64, Stale);
    scroll_request(input, output, 1, Width, 64, Stale);
    sequence = check_unchanged(input, output, endpoint, producer, sequence);
    IOSurfaceRef before = pull_routed_frame(input, output, endpoint, producer, ROUTED_FIRST_URL,
                                             1, ++sequence, NULL);
    servo_witness(before, false);
    release_frame(input, output, sequence, Applied);
    CFRelease(before);
    scroll_request(input, output, 1, 32, 64, Applied);

    sequence = check_input_paint(input, output, endpoint, producer, ROUTED_FIRST_URL, first, sequence,
                                 "wheel input reveals the second section on the same page");
    sequence = wait_for_document_ack(input, output, endpoint, producer, sequence,
                                     "CATE_FIXTURE_DRIVER_SCROLL_ACK_FD", false, true);
    for (int attempt = 0; attempt < 2; attempt++) {
        IOSurfaceRef after = pull_routed_frame(input, output, endpoint, producer, ROUTED_FIRST_URL,
                                                1, ++sequence, NULL);
        require(first != after, "a same-page snapshot keeps the pre-scroll surface separate");
        servo_witness(after, true);
        release_frame(input, output, sequence, Applied);
        CFRelease(after);
    }
    servo_witness(first, false);
    CFRelease(first);
    puts("Servo wheel statuses Busy, Stale and Applied verified; Metal observed same-page scroll pixels and retained frame 1.");
    puts("Repeated native snapshots kept the scrolled section on the same document generation.");
}

static void click_request(int input, int output, uint64_t generation, uint16_t x,
                          uint16_t y, uint8_t expected) {
    uint8_t request[13] = {PageClick};
    for (size_t index = 8; index > 0; index--) {
        request[index] = (uint8_t)generation;
        generation >>= 8;
    }
    request[9] = (uint8_t)(x >> 8);
    request[10] = (uint8_t)x;
    request[11] = (uint8_t)(y >> 8);
    request[12] = (uint8_t)y;
    probe_request(input, output, request, sizeof(request), expected);
}

static void check_click(int input, int output, mach_port_t endpoint, pid_t producer) {
    enum { Applied = 0, Busy = 2, Stale = 3 };
    uint8_t renderer = renderer_status(input, output);
    require(renderer_supports_page(renderer, 4), "routed renderer supports click activation");
    uint8_t sequence = 1;
    IOSurfaceRef first = pull_routed_frame(input, output, endpoint, producer, ROUTED_FIRST_URL,
                                            1, sequence, NULL);
    servo_witness(first, false);

    click_request(input, output, 1, 32, 32, Busy);
    release_frame(input, output, sequence, Applied);
    click_request(input, output, UINT64_C(0x0102030405060708), 32, 32, Stale);
    click_request(input, output, 1, Width, 32, Stale);
    click_request(input, output, 1, 32, Height, Stale);
    sequence = check_unchanged(input, output, endpoint, producer, sequence);
    sequence = wait_for_document_ack(input, output, endpoint, producer, sequence,
                                     "CATE_FIXTURE_DRIVER_GROWTH_ACK_FD", true, false);
    click_request(input, output, 1, 32, 32, Applied);

    check_input_paint(input, output, endpoint, producer, ROUTED_FIRST_URL, first, sequence,
                      "button activation swaps both colors on the same page");
    CFRelease(first);
    puts("Servo click statuses Busy, Stale and Applied verified; Metal observed same-page button activation pixels and retained frame 1.");
}

static void check_navigation_url(int output, const char *expected) {
    uint8_t length_bytes[2];
    read_reply(output, length_bytes, sizeof(length_bytes));
    size_t length = ((size_t)length_bytes[0] << 8) | length_bytes[1];
    char url[MAX_BROWSER_URL_BYTES];
    require(length != 0 && length <= sizeof(url) && length == strlen(expected),
            "pending canonical navigation URL length");
    read_reply(output, url, length);
    require(memcmp(url, expected, length) == 0, "report the exact pending navigation destination");
}

static uint8_t wait_for_navigation(int input, int output, mach_port_t endpoint, pid_t producer,
                                   uint8_t sequence, const char *current_url, uint8_t generation,
                                   const char *destination, bool current_changed) {
    for (int attempt = 0; attempt < 40; attempt++) {
        uint8_t status = routed_status(input, output, current_url, generation, PageChange);
        if (status == PendingNavigation) {
            check_navigation_url(output, destination);
            return sequence;
        }
        if (status == UnchangedPage) {
            usleep(100000);
            continue;
        }
        IOSurfaceRef same = read_routed_frame(output, endpoint, producer, ++sequence, status, NULL);
        servo_witness(same, current_changed);
        release_frame(input, output, sequence, 0);
        CFRelease(same);
    }
    require(false, "the native navigation proposes a canonical destination");
    return sequence;
}

static int loading_fixture_fd(const char *variable) {
    const char *value = getenv(variable);
    require(value != NULL, "the loading fixture supplies both private gate descriptors");
    char *end;
    long descriptor = strtol(value, &end, 10);
    require(*value && *end == '\0' && descriptor > STDERR_FILENO && descriptor <= INT_MAX,
            "valid private loading fixture descriptor");
    return (int)descriptor;
}

static void check_loading_retirement(int input, int output, mach_port_t endpoint, pid_t producer) {
    enum { Applied = 0, Unavailable = 1, Busy = 2, Stale = 3 };
    require(renderer_has_slots(renderer_status(input, output)), "loading fixture supports live slots");
    const uint64_t slot = open_page_slot(input, output);
    page_slot_request(input, output, SelectPageSlot, slot, Applied);

    IOSurfaceRef initial = pull_routed_frame(input, output, endpoint, producer, ROUTED_FIRST_URL,
                                             1, 1, NULL);
    servo_witness(initial, false);
    release_frame(input, output, 1, Applied);
    CFRelease(initial);

    click_request(input, output, 1, 32, 32, Applied);
    const int started = loading_fixture_fd("CATE_FIXTURE_LOADING_STARTED_FD");
    const int release = loading_fixture_fd("CATE_FIXTURE_LOADING_RELEASE_FD");
    struct pollfd ready = {.fd = started, .events = POLLIN};
    uint8_t observed = 0;
    for (int attempt = 0; attempt < 50; attempt++) {
        const uint8_t history[] = {PageHistory, 0, 0, 0, 0, 0, 0, 0, 1};
        uint8_t status;
        write_request(input, history, sizeof(history));
        read_reply(output, &status, sizeof(status));
        if (status == Applied) {
            uint8_t available;
            read_reply(output, &available, sizeof(available));
        } else {
            require(status == Unavailable || status == Busy || status == Stale,
                    "history can temporarily be unavailable during navigation");
        }
        if (poll(&ready, 1, 50) == 1) {
            read_reply(started, &observed, sizeof(observed));
            break;
        }
    }
    require(observed == 1, "the next private main document request reached the held response");
    const uint8_t retired = page_slot_status(input, output, RetirePageSlot, slot);
    const uint8_t selected = page_slot_status(input, output, SelectPageSlot, slot);
    write_request(release, &observed, sizeof(observed));
    close(started);
    close(release);
    printf("Loading native page: retire=%u select=%u\n", (unsigned)retired, (unsigned)selected);

    const uint64_t clean = open_page_slot(input, output);
    page_slot_request(input, output, RetirePageSlot, clean, Applied);
    page_slot_request(input, output, SelectPageSlot, clean, Stale);
    puts("A separate empty native slot can be retired and becomes stale.");
}

static void check_link_navigation(int input, int output, mach_port_t endpoint, pid_t producer) {
    enum { Applied = 0, Stale = 3 };
    uint8_t renderer = renderer_status(input, output);
    require(renderer_supports_page(renderer, 5), "routed renderer supports link navigation");
    bool in_page = getenv("CATE_FIXTURE_NAVIGATE_IN_PAGE") != NULL;
    uint8_t sequence = 1;
    IOSurfaceRef first = pull_routed_frame(input, output, endpoint, producer, ROUTED_FIRST_URL,
                                            1, sequence, NULL);
    servo_witness(first, false);
    release_frame(input, output, sequence, Applied);
    require(routed_status(input, output, ROUTED_SECOND_URL, 2, PageAdopt) == Stale,
            "cannot adopt before an actual link navigation");

    click_request(input, output, 1, 32, 32, Applied);
    sequence = wait_for_navigation(input, output, endpoint, producer, sequence,
                                   ROUTED_FIRST_URL, 1, ROUTED_SECOND_URL, false);
    require(routed_status(input, output, ROUTED_SECOND_URL, 1, PageAdopt) == Stale,
            "cannot adopt using the old generation");
    require(routed_status(input, output, ROUTED_SECOND_URL, 3, PageAdopt) == Stale,
            "cannot adopt by skipping a generation");
    require(routed_status(input, output, ROUTED_FIRST_URL, 2, PageAdopt) == Stale,
            "cannot adopt a different URL at the next generation");
    require(routed_status(input, output, ROUTED_FIRST_URL, 1, PageSnapshot) == PendingNavigation,
            "failed adoption preserves the exact pending destination");
    check_navigation_url(output, ROUTED_SECOND_URL);

    uint8_t adopted = routed_status(input, output, ROUTED_SECOND_URL, 2, PageAdopt);
    IOSurfaceRef second = read_routed_frame(output, endpoint, producer, ++sequence, adopted, NULL);
    require(first != second, "adopted navigation has independently owned storage");
    servo_witness(second, !in_page);
    servo_witness(first, false);
    release_frame(input, output, sequence, Applied);
    require(routed_status(input, output, ROUTED_FIRST_URL, 1, PageChange) == Stale,
            "the old navigation generation is retired");

    IOSurfaceRef snapshot = pull_routed_frame(input, output, endpoint, producer, ROUTED_SECOND_URL,
                                               2, ++sequence, NULL);
    servo_witness(snapshot, !in_page);
    release_frame(input, output, sequence, Applied);
    CFRelease(snapshot);
    if (getenv("CATE_FIXTURE_NAVIGATE_BACK") != NULL) {
        const uint8_t history[] = {PageHistory, 0, 0, 0, 0, 0, 0, 0, 2};
        probe_request(input, output, history, sizeof(history), Applied);
        uint8_t available;
        read_reply(output, &available, sizeof(available));
        require(available == 1, "the second history entry has Back and no Forward history");

        const uint8_t back[] = {PageTraverse, 0, 0, 0, 0, 0, 0, 0, 2, 1};
        probe_request(input, output, back, sizeof(back), Applied);
        sequence = wait_for_navigation(input, output, endpoint, producer, sequence,
                                       ROUTED_SECOND_URL, 2, ROUTED_FIRST_URL, !in_page);
        uint8_t restored = routed_status(input, output, ROUTED_FIRST_URL, 3, PageAdopt);
        IOSurfaceRef previous = read_routed_frame(output, endpoint, producer, ++sequence, restored, NULL);
        servo_witness(previous, false);
        servo_witness(second, !in_page);
        release_frame(input, output, sequence, Applied);
        CFRelease(previous);

        const uint8_t history_after[] = {PageHistory, 0, 0, 0, 0, 0, 0, 0, 3};
        probe_request(input, output, history_after, sizeof(history_after), Applied);
        read_reply(output, &available, sizeof(available));
        require(available == 2, "Back restores the first document and leaves Forward available");
        puts("Native Back restored the exact prior page and its pixels under a fresh generation.");
    }
    CFRelease(second);
    CFRelease(first);
    if (!in_page) {
        puts("Servo link navigation reported the exact destination, rejected stale adoption, and published both retained frame colors.");
    }
}

enum { TextKey = 1, EnterKey = 2, BackspaceKey = 3, DownKey = 9, HomeKey = 10 };

static uint8_t key_status(int input, int output, uint64_t generation, uint8_t kind,
                          const char *value) {
    uint8_t request[12 + 64] = {PageKey};
    size_t length = value ? strlen(value) : 0;
    require(length <= sizeof(request) - 12 && ((kind == TextKey) == (length != 0)),
            "bounded keyboard payload matches its input kind");
    for (size_t index = 8; index > 0; index--) {
        request[index] = (uint8_t)generation;
        generation >>= 8;
    }
    request[9] = kind;
    request[10] = (uint8_t)(length >> 8);
    request[11] = (uint8_t)length;
    if (length != 0) {
        memcpy(request + 12, value, length);
    }
    uint8_t reply;
    write_request(input, request, 12 + length);
    read_reply(output, &reply, sizeof(reply));
    return reply;
}

enum { ShiftHeld = 1, CommandHeld = 8 };

/* A press with modifiers. Returns what the page copied, or nil. */
static NSString *page_press(int input, int output, uint8_t held, char key, NSString *lent,
                            bool *used) {
    enum { PressPageKey = 37, Answer = 2, Used = 1 };
    NSData *text = [lent dataUsingEncoding:NSUTF8StringEncoding];
    const uint32_t length = htonl(lent ? (uint32_t)text.length : UINT32_MAX);
    uint8_t header[17] = {PressPageKey, 0, 0, 0, 0, 0, 0, 0, 1, held, Answer, 1, 4};
    memcpy(header + 13, &length, sizeof(length));
    const char name[] = {key, 'K', 'e', 'y', (char)toupper(key)};
    write_request(input, header, sizeof(header));
    write_request(input, name, sizeof(name));
    if (text.length != 0) {
        write_request(input, text.bytes, text.length);
    }
    uint8_t answer[2];
    read_reply(output, answer, sizeof(answer));
    require(answer[0] == 0, "the page answered the press");
    *used = answer[1] == Used;
    uint32_t copied;
    read_reply(output, &copied, sizeof(copied));
    copied = ntohl(copied);
    if (copied == UINT32_MAX) {
        return nil;
    }
    require(copied < 4096, "bounded copy from the fixture page");
    NSMutableData *data = [NSMutableData dataWithLength:copied];
    read_reply(output, data.mutableBytes, copied);
    return [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
}

/* A press with Command that the page uses. */
static NSString *command_press(int input, int output, char key, NSString *lent) {
    bool used;
    NSString *copied = page_press(input, output, CommandHeld, key, lent, &used);
    require(used, "the page used the Command key");
    return copied;
}

static void key_request(int input, int output, uint64_t generation, uint8_t kind,
                        const char *value, uint8_t expected) {
    require(key_status(input, output, generation, kind, value) == expected,
            "expected exact probe key status");
}

static IOSurfaceRef read_password_state(int input, int output, mach_port_t endpoint,
                                        pid_t producer, uint8_t *sequence, bool changed) {
    for (int attempt = 0; attempt < 40; attempt++) {
        const uint8_t status = routed_status(input, output, ROUTED_FIRST_URL, 1, PageChange);
        if (status == UnchangedPage) {
            usleep(100000);
            continue;
        }
        ++(*sequence);
        IOSurfaceRef surface = read_routed_frame(output, endpoint, producer, *sequence, status, NULL);
        const bool current = servo_color_order(surface, false) == changed;
        release_frame(input, output, *sequence, 0);
        if (current) {
            return surface;
        }
        CFRelease(surface);
    }
    require(false, "the current password state has painted its expected color marker");
    return NULL;
}

static bool same_password_pixels(IOSurfaceRef first, IOSurfaceRef second) {
    require(IOSurfaceLock(first, kIOSurfaceLockReadOnly, NULL) == 0,
            "lock the original password frame");
    require(IOSurfaceLock(second, kIOSurfaceLockReadOnly, NULL) == 0,
            "lock the new password frame");
    const uint8_t *old_pixels = IOSurfaceGetBaseAddress(first);
    const uint8_t *new_pixels = IOSurfaceGetBaseAddress(second);
    require(old_pixels != NULL && new_pixels != NULL, "read the actual painted password frames");
    const size_t old_stride = IOSurfaceGetBytesPerRow(first);
    const size_t new_stride = IOSurfaceGetBytesPerRow(second);
    bool same = true;
    for (size_t y = 44; y < 62; y++) {
        same &= memcmp(old_pixels + y * old_stride + 2 * 4,
                       new_pixels + y * new_stride + 2 * 4, 60 * 4) == 0;
    }
    IOSurfaceUnlock(second, kIOSurfaceLockReadOnly, NULL);
    IOSurfaceUnlock(first, kIOSurfaceLockReadOnly, NULL);
    return same;
}

/* True when the page reports `expected` soon after the input before it. */
static bool page_shows(int input, int output, const char *what, const char *script,
                       NSString *expected) {
    NSString *seen = nil;
    for (int attempt = 0; attempt < 10 && ![seen isEqual:expected]; attempt++) {
        usleep(50000);
        seen = evaluate_page(input, output, script);
    }
    const bool shown = [seen isEqual:expected];
    printf("%s %s: %s\n", shown ? "PASS" : "FAIL", what, seen.UTF8String);
    return shown;
}

/* Undo in a plain field, and typing and pasting in an editable element. */
static bool check_page_editing(int input, int output) {
    enum { Applied = 0 };
    evaluate_page(input, output,
        "(() => { const add = (name, html) => { const box = document.createElement('div');"
        " box.innerHTML = html; window[name] = box.firstChild; document.body.append(box); };"
        " add('plain', '<textarea></textarea>'); add('rich', '<div contenteditable>a</div>');"
        " window.seen = []; for (const type of ['keydown', 'beforeinput', 'input', 'paste'])"
        " rich.addEventListener(type, event => seen.push(type)); plain.focus(); return 0; })()");
    key_request(input, output, 1, TextKey, "one", Applied);
    bool passed = page_shows(input, output, "typing in a field", "plain.value", @"\"one\"");
    bool used;
    (void)page_press(input, output, CommandHeld, 'z', nil, &used);
    passed &= page_shows(input, output, "undo in a field", "plain.value", @"\"\"");
    (void)page_press(input, output, CommandHeld | ShiftHeld, 'Z', nil, &used);
    passed &= page_shows(input, output, "redo in a field after undo", "plain.value", @"\"one\"");
    evaluate_page(input, output, "(() => { rich.focus(); getSelection().collapse(rich.firstChild, 1);"
                                 " return 0; })()");
    passed &= page_shows(input, output, "focus in an editable element",
                         "document.activeElement === rich", @"true");
    key_request(input, output, 1, TextKey, "b", Applied);
    passed &= page_shows(input, output, "typing in an editable element", "rich.textContent", @"\"ab\"");
    (void)page_press(input, output, CommandHeld, 'v', @"c", &used);
    passed &= page_shows(input, output, "pasting in an editable element", "rich.textContent", @"\"abc\"");
    key_request(input, output, 1, BackspaceKey, NULL, Applied);
    passed &= page_shows(input, output, "deleting in an editable element", "rich.textContent", @"\"ab\"");
    printf("Events the editable element saw: %s\n",
           evaluate_page(input, output, "seen.join(' ')").UTF8String);
    printf("document.execCommand: %s\n",
           evaluate_page(input, output, "typeof document.execCommand").UTF8String);
    evaluate_page(input, output, "(() => { plain.parentNode.remove(); rich.parentNode.remove();"
                                 " document.querySelector('input').focus(); return 0; })()");
    return passed;
}

static void check_keyboard(int input, int output, mach_port_t endpoint, pid_t producer) {
    enum { Applied = 0, Busy = 2, Stale = 3 };
    uint8_t renderer = renderer_status(input, output);
    require(renderer_supports_page(renderer, 6), "routed renderer supports keyboard input");
    uint8_t sequence = 1;
    IOSurfaceRef first = pull_routed_frame(input, output, endpoint, producer, ROUTED_FIRST_URL,
                                            1, sequence, NULL);
    servo_witness(first, false);
    release_frame(input, output, sequence, Applied);
    click_request(input, output, 1, 32, 32, Applied);
    if (getenv("CATE_FIXTURE_DRIVER_OBSTRUCTED_CLICK") != NULL) {
        click_request(input, output, 1, 32, 52, Applied);
        click_request(input, output, 1, 52, 32, Applied);
        check_input_paint(input, output, endpoint, producer, ROUTED_FIRST_URL, first, sequence,
                          "the fixture reports hit-testing and activations after both raw clicks");
        CFRelease(first);
        return;
    }
    if (getenv("CATE_FIXTURE_DRIVER_PASSWORD_MASK") != NULL) {
        IOSurfaceRef replacement = read_password_state(
            input, output, endpoint, producer, &sequence, true);
        require(first != replacement && same_password_pixels(first, replacement),
                "different same-length password values have identical pixels in the field");
        click_request(input, output, 1, 32, 32, Applied);
        IOSurfaceRef empty = read_password_state(
            input, output, endpoint, producer, &sequence, false);
        require(empty != replacement && !same_password_pixels(replacement, empty),
                "clearing the password removes its visible mask");
        CFRelease(empty);
        CFRelease(replacement);
        CFRelease(first);
        puts("Signed Browser pixels masked two different values and changed when the field was cleared.");
        return;
    }
    if (getenv("CATE_FIXTURE_DRIVER_READ_PAGE_STATE") != NULL) {
        check_input_paint(input, output, endpoint, producer, ROUTED_FIRST_URL, first, sequence,
                          "the page reports its private document state");
        CFRelease(first);
        return;
    }
    if (getenv("CATE_FIXTURE_DRIVER_SIGNUP_PAIR") != NULL) {
        const char *password = "synthetic-signup-20!";
        key_request(input, output, 1, TextKey, password, Applied);
        click_request(input, output, 1, 32, 52, Applied);
        key_request(input, output, 1, TextKey, password, Applied);
        key_request(input, output, 1, EnterKey, NULL, Applied);
        check_input_paint(input, output, endpoint, producer, ROUTED_FIRST_URL, first, sequence,
                          "the fixture reports both password fields and the retained value state");
        CFRelease(first);
        return;
    }
    const char *operation = getenv("CATE_FIXTURE_DRIVER_WINDOW_OPERATION");
    if (operation != NULL) {
        if (strcmp(operation, "prompt") == 0) {
            key_request(input, output, 1, TextKey, "release-ready", Applied);
        }
        if (strcmp(operation, "popup") != 0) {
            key_request(input, output, 1, EnterKey, NULL, Applied);
        }
        check_input_paint(input, output, endpoint, producer, ROUTED_FIRST_URL, first, sequence,
                          "the private page reported its JavaScript window operation");
        CFRelease(first);
        return;
    }

    IOSurfaceRef focused = pull_routed_frame(input, output, endpoint, producer, ROUTED_FIRST_URL,
                                              1, ++sequence, NULL);
    servo_witness(focused, false);
    key_request(input, output, 1, TextKey, "busy", Busy);
    release_frame(input, output, sequence, Applied);
    CFRelease(focused);
    key_request(input, output, UINT64_C(0x0102030405060708), TextKey, "stale", Stale);

    if (getenv("CATE_FIXTURE_DRIVER_NONEDITABLE") != NULL) {
        uint8_t status = key_status(input, output, 1, TextKey, "Cate fixture");
        printf("Native noneditable text reply: %u\n", (unsigned)status);
        key_request(input, output, 1, EnterKey, NULL, Applied);
        check_input_paint(input, output, endpoint, producer, ROUTED_FIRST_URL, first, sequence,
                          "the noneditable button retained focus and reported unchanged text");
        CFRelease(first);
        return;
    }

    if (getenv("CATE_FIXTURE_DRIVER_NAMED_VALUE") != NULL) {
        key_request(input, output, 1, TextKey, "changed", Applied);
    } else if (getenv("CATE_FIXTURE_DRIVER_SELECT") != NULL) {
        key_request(input, output, 1, DownKey, NULL, Applied);
        key_request(input, output, 1, DownKey, NULL, Applied);
        key_request(input, output, 1, HomeKey, NULL, Applied);
    } else {
        key_request(input, output, 1, TextKey, "Cate ", Applied);
        key_request(input, output, 1, TextKey, "\xc3\xa9!", Applied);
        key_request(input, output, 1, BackspaceKey, NULL, Applied);
        if (CHECK_KEY_PRESSES) {
            require(command_press(input, output, 'a', nil) == nil, "Command-A copies nothing");
            require([command_press(input, output, 'c', nil) isEqual:@"Cate \u00e9"],
                    "Command-C returns the selected text");
            require([command_press(input, output, 'x', nil) isEqual:@"Cate \u00e9"],
                    "Command-X returns the text it removes");
            require(command_press(input, output, 'v', @"Cate \u00e9") == nil,
                    "Command-V pastes the lent text");
        }
    }
    if (CHECK_PAGE_EDITING) {
        require(check_page_editing(input, output), "the page edits its fields and editable elements");
    }
    sequence = check_unchanged(input, output, endpoint, producer, sequence);
    key_request(input, output, 1, EnterKey, NULL, Applied);

    check_input_paint(input, output, endpoint, producer, ROUTED_FIRST_URL, first, sequence,
                      "focused input receives both text payloads, edits, and submits the same page");
    CFRelease(first);
    puts("Servo keyboard statuses Busy, Stale and Applied verified; Metal observed edited form submission and retained frame 1.");
}

static void check_workflow_isolation(int input, int output, mach_port_t endpoint, pid_t producer) {
    require(renderer_has_slots(renderer_status(input, output)), "workflow fixture supports two live pages");
    const char *urls[] = {ROUTED_FIRST_URL, ROUTED_SECOND_URL};
    uint64_t slots[] = {open_page_slot(input, output), open_page_slot(input, output)};
    require(slots[0] != slots[1], "the two workflows use different live slots");
    IOSurfaceRef initial[2];
    uint8_t sequence = 0;
    for (size_t index = 0; index < 2; index++) {
        page_slot_request(input, output, SelectPageSlot, slots[index], 0);
        initial[index] = pull_routed_frame(input, output, endpoint, producer, urls[index],
                                            1, ++sequence, NULL);
        servo_witness(initial[index], false);
        release_frame(input, output, sequence, 0);
    }

    if (CHECK_WORKFLOW_ISOLATION == 2) {
        const char *keys[] = {"abcde", "VWXYZ"};
        for (size_t index = 0; index < 2; index++) {
            page_slot_request(input, output, SelectPageSlot, slots[index], 0);
            click_request(input, output, 1, 32, 32, 0);
            IOSurfaceRef focused = pull_routed_frame(input, output, endpoint, producer, urls[index],
                                                    1, ++sequence, NULL);
            release_frame(input, output, sequence, 0);
            CFRelease(focused);
        }
        for (size_t key = 0; key < 5; key++) {
            for (size_t index = 0; index < 2; index++) {
                char text[] = {keys[index][key], '\0'};
                page_slot_request(input, output, SelectPageSlot, slots[index], 0);
                key_request(input, output, 1, TextKey, text, 0);
                click_request(input, output, 1, 32, 32, 0);
            }
        }
        for (size_t index = 0; index < 2; index++) {
            page_slot_request(input, output, SelectPageSlot, slots[index], 0);
            click_request(input, output, 1, 32, 52, 0);
        }
    } else {
        page_slot_request(input, output, SelectPageSlot, slots[0], 0);
        sequence = wait_for_document_ack(input, output, endpoint, producer, sequence,
                                         "CATE_FIXTURE_WORKFLOW_INITIAL_ACK_FD", false, false);
        click_request(input, output, 1, 32, 32, 0);
        if (getenv("CATE_FIXTURE_WORKFLOW_SHOP") != NULL) {
            key_request(input, output, 1, TextKey, "agent@example.test", 0);
            sequence = wait_for_document_ack(input, output, endpoint, producer, sequence,
                                             "CATE_FIXTURE_WORKFLOW_EMAIL_ACK_FD", false, false);
            key_request(input, output, 1, TextKey, "private-fixture-value", 0);
        } else {
            key_request(input, output, 1, TextKey, "First issue", 0);
        }
        if (getenv("CATE_FIXTURE_WORKFLOW_SCROLL_ACK_FD") != NULL) {
            scroll_request(input, output, 1, 32, 2956, 0);
            sequence = wait_for_document_ack(input, output, endpoint, producer, sequence,
                                             "CATE_FIXTURE_WORKFLOW_SCROLL_ACK_FD", false, false);
        }
        click_request(input, output, 1, 32, 52, 0);

        page_slot_request(input, output, SelectPageSlot, slots[1], 0);
        click_request(input, output, 1, 32, 32, 0);
        key_request(input, output, 1, TextKey, "Second issue", 0);
        click_request(input, output, 1, 32, 52, 0);

        page_slot_request(input, output, SelectPageSlot, slots[0], 0);
        sequence = wait_for_document_ack(input, output, endpoint, producer, sequence,
                                         "CATE_FIXTURE_WORKFLOW_REPLACEMENT_ACK_FD", false, false);
        click_request(input, output, 1, 32, 52, 0);
    }
    for (size_t index = 0; index < 2; index++) {
        page_slot_request(input, output, SelectPageSlot, slots[index], 0);
        sequence = check_input_paint(input, output, endpoint, producer, urls[index],
                                     initial[index], sequence,
                                     "the selected workflow keeps only its own input and clicks");
        CFRelease(initial[index]);
    }
    if (CHECK_WORKFLOW_ISOLATION == 2) {
        puts("Interleaved native input reached the matching live Servo slots: abcde and VWXYZ verified.");
    } else {
        puts("Interleaved native input reached the matching live Servo slots: first text with two clicks, second text with one.");
    }
}

static void check_memory_retention(int input, int output, mach_port_t endpoint, pid_t producer) {
    require(renderer_has_slots(renderer_status(input, output)), "retention fixture supports live slots");
    const uint64_t manual = open_page_slot(input, output);
    const uint64_t edited = open_page_slot(input, output);
    page_slot_request(input, output, SelectPageSlot, manual, 0);
    uint8_t sequence = 1;
    IOSurfaceRef initial_manual = pull_routed_frame(input, output, endpoint, producer,
                                                    ROUTED_FIRST_URL, 1, sequence, NULL);
    servo_witness(initial_manual, false);
    release_frame(input, output, sequence, 0);
    CFRelease(initial_manual);

    page_slot_request(input, output, SelectPageSlot, edited, 0);
    IOSurfaceRef initial_edited = pull_routed_frame(input, output, endpoint, producer,
                                                    ROUTED_SECOND_URL, 1, ++sequence, NULL);
    servo_witness(initial_edited, false);
    release_frame(input, output, sequence, 0);
    click_request(input, output, 1, 32, 32, 0);
    key_request(input, output, 1, TextKey, "Unsaved", 0);
    sequence = check_input_paint(input, output, endpoint, producer, ROUTED_SECOND_URL,
                                 initial_edited, sequence, "the native edit changes the original form");
    CFRelease(initial_edited);

    page_slot_request(input, output, RetirePageSlot, manual, 0);
    page_slot_request(input, output, SelectPageSlot, manual, 3);
    const uint64_t reopened = open_page_slot(input, output);
    require(reopened > edited, "reopening the retired slot assigns a fresh identity");
    page_slot_request(input, output, SelectPageSlot, reopened, 0);
    IOSurfaceRef replacement = pull_routed_frame(input, output, endpoint, producer,
                                                  ROUTED_FIRST_URL, 1, ++sequence, NULL);
    servo_witness(replacement, false);
    release_frame(input, output, sequence, 0);
    CFRelease(replacement);

    page_slot_request(input, output, SelectPageSlot, edited, 0);
    IOSurfaceRef retained = pull_routed_frame(input, output, endpoint, producer,
                                              ROUTED_SECOND_URL, 1, ++sequence, NULL);
    servo_witness(retained, true);
    release_frame(input, output, sequence, 0);
    CFRelease(retained);
    puts(MEMORY_REOPEN_WITNESS);
}

static void check_shadow_lifecycle(int input, int output, mach_port_t endpoint, pid_t producer) {
    require(renderer_has_slots(renderer_status(input, output)), "lifecycle fixture supports live slots");
    const char *forms[] = {"editable", "clean", "dirty-input", "dirty-textarea", "dirty-select", "restored"};
    const char *media[] = {"media-playing", "media-paused"};
    const bool playing_fixture = CHECK_SHADOW_LIFECYCLE == 1;
    const char **states = playing_fixture ? media : forms;
    const size_t count = playing_fixture ? sizeof(media) / sizeof(*media) : sizeof(forms) / sizeof(*forms);
    const char *base = ROUTED_FIRST_URL;
    const char *path = strrchr(base, '/');
    require(path != NULL, "lifecycle route has an admitted origin");
    uint8_t sequence = 0;
    for (size_t index = 0; index < count; index++) {
        char url[MAX_BROWSER_URL_BYTES + 1];
        int length = snprintf(url, sizeof(url), "%.*s/shadow/%s", (int)(path - base), base, states[index]);
        require(length > 0 && (size_t)length < sizeof(url), "bounded lifecycle route");
        const uint64_t slot = open_page_slot(input, output);
        page_slot_request(input, output, SelectPageSlot, slot, 0);
        IOSurfaceRef initial = pull_routed_frame(input, output, endpoint, producer, url, 1, ++sequence, NULL);
        servo_witness(initial, false);
        release_frame(input, output, sequence, 0);
        click_request(input, output, 1, 32, 32, 0);
        sequence = check_input_paint(input, output, endpoint, producer, url, initial, sequence,
                                     "the nested page must submit its live DOM-state witness before retirement");
        CFRelease(initial);

        const uint8_t retired = page_slot_status(input, output, RetirePageSlot, slot);
        const uint8_t selected = page_slot_status(input, output, SelectPageSlot, slot);
        printf("Shadow page %s: retire=%u select=%u\n", states[index], (unsigned)retired, (unsigned)selected);
    }
}

static void check_frame_lifecycle(int input, int output, mach_port_t endpoint, pid_t producer) {
    const uint8_t pull = 9;
    IOSurfaceRef first = pull_frame(input, output, endpoint, producer, 1);
    servo_witness(first, false);
    probe_request(input, output, &pull, sizeof(pull), 2);
    release_frame(input, output, 0, 3);
    probe_request(input, output, &pull, sizeof(pull), 2);
    release_frame(input, output, 1, 0);

    IOSurfaceRef second = pull_frame(input, output, endpoint, producer, 2);
    require(first != second, "each published frame has independently owned storage");
    servo_witness(second, true);
    servo_witness(first, false);
    release_frame(input, output, 1, 3);
    probe_request(input, output, &pull, sizeof(pull), 2);
    release_frame(input, output, 2, 0);
    release_frame(input, output, 2, 3);
    CFRelease(second);
    CFRelease(first);
    puts("Servo transferred two numbered frames from one WebView; busy, stale release and retained pixels verified.");
}

static void open_pdf(int input, int output, NSData *scan, char token[PdfTokenBytes + 1]) {
    uint8_t request[9] = {OpenPdf};
    uint64_t length = scan.length;
    require(length >= 5 && length < 4096 && memcmp(scan.bytes, "%PDF-", 5) == 0,
            "read the bounded four-color scan fixture");
    for (size_t index = 8; index > 0; index--) {
        request[index] = (uint8_t)length;
        length >>= 8;
    }
    write_request(input, request, sizeof(request));
    write_request(input, scan.bytes, scan.length);
    uint8_t status;
    read_reply(output, &status, sizeof(status));
    require(status == 0, "host accepted the PDF capture");
    read_reply(output, token, PdfTokenBytes);
    token[PdfTokenBytes] = '\0';
    require(memcmp(token, "cate-pdf://", 11) == 0 &&
                strspn(token + 11, "0123456789abcdef") == 32,
            "host returned an exact opaque PDF capture token");
}

static void close_pdf(int input, int output, const char *token, uint8_t expected) {
    uint8_t request[1 + PdfTokenBytes] = {ClosePdf};
    memcpy(request + 1, token, PdfTokenBytes);
    probe_request(input, output, request, sizeof(request), expected);
}

static bool pdf_scan_colors(IOSurfaceRef surface) {
    require(IOSurfaceGetWidth(surface) == PdfWidth && IOSurfaceGetHeight(surface) == PdfHeight &&
                IOSurfaceGetPixelFormat(surface) == kCVPixelFormatType_32BGRA,
            "PDF frame has the admitted dimensions and pixel format");
    require(IOSurfaceLock(surface, kIOSurfaceLockReadOnly, NULL) == kIOReturnSuccess,
            "lock the imported PDF surface for readback");
    const uint8_t *base = IOSurfaceGetBaseAddress(surface);
    size_t stride = IOSurfaceGetBytesPerRow(surface);
    require(base != NULL && stride >= 4 * PdfWidth, "read the PDF surface's BGRA rows");
    // The fixture scan has four solid quadrants. The viewer chooses their
    // placement and scale, so inspect the full composed surface.
    const uint8_t colors[4][3] = {
        {64, 32, 240}, {96, 208, 16}, {224, 80, 40}, {32, 216, 248},
    };
    size_t matches[4] = {0};
    for (size_t y = 0; y < PdfHeight; y++) {
        const uint8_t *pixel = base + y * stride;
        for (size_t x = 0; x < PdfWidth; x++, pixel += 4) {
            if (pixel[3] == 255) {
                for (size_t color = 0; color < 4; color++) {
                    if (abs(pixel[0] - colors[color][0]) <= 3 &&
                        abs(pixel[1] - colors[color][1]) <= 3 &&
                        abs(pixel[2] - colors[color][2]) <= 3) {
                        matches[color]++;
                    }
                }
            }
        }
    }
    require(IOSurfaceUnlock(surface, kIOSurfaceLockReadOnly, NULL) == kIOReturnSuccess,
            "unlock the imported PDF surface");
    return matches[0] >= 16 && matches[1] >= 16 && matches[2] >= 16 && matches[3] >= 16;
}

static IOSurfaceRef pull_pdf_scan(int input, int output, mach_port_t endpoint, pid_t producer,
                                  const char *token, uint64_t generation, uint8_t *sequence) {
    uint8_t opcode = PdfSnapshot;
    const uint64_t deadline = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) + UINT64_C(15000000000);
    while (*sequence < 254 && clock_gettime_nsec_np(CLOCK_UPTIME_RAW) < deadline) {
        uint8_t status = frame_status(input, output, token, generation, PdfWidth, PdfHeight, opcode);
        opcode = PdfChange;
        if (status == UnchangedPage) {
            continue;
        }
        require(status == 0, "expected an acknowledged PDF frame");
        read_frame_sequence(output, ++*sequence);
        IOSurfaceRef surface = import_surface(endpoint, producer, *sequence);
        if (pdf_scan_colors(surface)) {
            return surface;
        }
        release_frame(input, output, *sequence, 0);
        CFRelease(surface);
    }
    require(false, "all four scan colors appear in the captured PDF frame");
    return NULL;
}

static void check_pdf_frames(int input, int output, mach_port_t endpoint, pid_t producer) {
    uint8_t renderer = renderer_status(input, output);
    require(renderer == PdfRenderer || renderer == PageSlotsPdfRenderer ||
                renderer == PageSlotsPdfReloadRenderer || renderer == PageSlotsPdfControlsRenderer,
            "host advertises the native PDF renderer");
    NSData *scan = [NSData dataWithContentsOfFile:@PDF_SCAN_PATH];
    char first_token[PdfTokenBytes + 1];
    uint8_t sequence = 0;
    open_pdf(input, output, scan, first_token);
    IOSurfaceRef first = pull_pdf_scan(input, output, endpoint, producer, first_token, 1, &sequence);
    require(frame_status(input, output, first_token, 1, PdfWidth, PdfHeight, PdfChange) == 2,
            "a second pull is busy while the PDF frame is leased");
    close_pdf(input, output, first_token, 0);
    require(frame_status(input, output, first_token, 1, PdfWidth, PdfHeight, PdfSnapshot) == 2,
            "closing the capture preserves the outstanding frame lease");
    require(pdf_scan_colors(first), "retirement preserves the consumer's acquired pixels");
    const uint8_t first_sequence = sequence;
    release_frame(input, output, first_sequence, 0);
    release_frame(input, output, first_sequence, 3);
    require(frame_status(input, output, first_token, 1, PdfWidth, PdfHeight, PdfSnapshot) == 3,
            "a closed capture cannot produce a new frame");

    char next_token[PdfTokenBytes + 1];
    open_pdf(input, output, scan, next_token);
    require(strcmp(first_token, next_token) != 0, "replacement PDF receives a fresh origin");
    require(frame_status(input, output, next_token, 1, PdfWidth, PdfHeight, PdfSnapshot) == 3,
            "a replacement token cannot reuse the retired presentation generation");
    close_pdf(input, output, first_token, 2);
    IOSurfaceRef next = pull_pdf_scan(input, output, endpoint, producer, next_token, 2, &sequence);
    release_frame(input, output, first_sequence, 3);
    require(frame_status(input, output, next_token, 2, PdfWidth, PdfHeight, PdfChange) == 2,
            "a stale release preserves the replacement frame lease");
    release_frame(input, output, sequence, 0);
    close_pdf(input, output, next_token, 0);
    require(pdf_scan_colors(first), "replacement and release preserve the first acquired surface");
    CFRelease(next);
    CFRelease(first);
    puts("Servo PDF frame receipt, scan colors, close, replacement token and frame lease verified.");
}

static void wait_for_website_storage(int input, int output, mach_port_t endpoint,
                                     pid_t producer, const char *url, bool swapped,
                                     uint8_t *sequence) {
    const uint8_t blue[] = {187, 103, 29, 255};
    const uint8_t gold[] = {43, 169, 241, 255};
    wait_for_routed_colors(input, output, endpoint, producer, url, sequence,
                           swapped ? gold : blue, swapped ? blue : gold,
                           "cookie, localStorage and IndexedDB checks produce the exact pixels");
}

static void check_website_storage(int input, int output, mach_port_t endpoint,
                                  pid_t producer, enum LaunchCase test) {
    const char *url = ROUTED_FIRST_URL;
    const char *result = "Seeded a cookie, localStorage and IndexedDB in the approved profile.";
    if (test == ReopenStorage) {
        url = ROUTED_STORAGE_REOPEN_URL;
        result = "Reopened the same private profile and read all three persisted values in a new child.";
    } else if (test == IsolatedStorage) {
        url = ROUTED_STORAGE_ISOLATION_URL;
        result = "A separate private profile saw none of the values at the same HTTP origin.";
    }
    uint64_t first_slot = 0;
    if (test == SeedStorage) {
        require(renderer_has_slots(renderer_status(input, output)), "storage witness supports two live pages");
        first_slot = open_page_slot(input, output);
        page_slot_request(input, output, SelectPageSlot, first_slot, 0);
    }
    uint8_t sequence = 0;
    wait_for_website_storage(input, output, endpoint, producer, url, test != IsolatedStorage, &sequence);
    puts(result);
    if (test == SeedStorage) {
        uint64_t peer_slot = open_page_slot(input, output);
        require(peer_slot != first_slot, "the second live page has a separate slot");
        page_slot_request(input, output, SelectPageSlot, peer_slot, 0);
        wait_for_website_storage(input, output, endpoint, producer, ROUTED_STORAGE_PEER_URL, true,
                                 &sequence);
        puts("A second live Servo page shares the approved profile's authenticated session.");
    }
}

static bool run_case(bool candidate, enum LaunchCase test) {
    mach_port_t endpoint = receive_port();
    mach_ok(mach_port_insert_right(mach_task_self(), endpoint, endpoint, MACH_MSG_TYPE_MAKE_SEND),
            "prepare app-owned private endpoint");
    xpc_connection_t broker = xpc_connection_create(BROKER_ID, NULL);
    require(xpc_connection_set_peer_code_signing_requirement(broker, "identifier \"" BROKER_ID "\"") == 0,
            "require signed fixture broker peer");
    xpc_connection_set_event_handler(broker, ^(xpc_object_t event) { (void)event; });
    xpc_connection_activate(broker);
    xpc_object_t request = xpc_dictionary_create(NULL, NULL, 0);
    xpc_dictionary_set_string(request, "op", "launch");
    xpc_dictionary_set_bool(request, "candidate", candidate);
    if (test == IsolatedStorage) {
        xpc_dictionary_set_bool(request, "isolated-storage", true);
    }
    xpc_dictionary_set_mach_send(request, "private-endpoint", endpoint);
    if (candidate && CHECK_ROUTED_FRAMES) {
        const char *dial_port = getenv("CATE_PAGE_DIAL_PORT");
        const char *dial_token = getenv("CATE_PAGE_DIAL_TOKEN");
        require(dial_port && dial_token, "fixture process received the private dial endpoint");
        xpc_dictionary_set_string(request, "dial-port", dial_port);
        xpc_dictionary_set_string(request, "dial-token", dial_token);
    }
    xpc_object_t reply = xpc_connection_send_message_with_reply_sync(broker, request);
    if (xpc_get_type(reply) != XPC_TYPE_DICTIONARY) {
        require(reply == XPC_ERROR_CONNECTION_INVALID, "expected an unavailable embedded broker");
        return false;
    }
    pid_t producer_pid = xpc_dictionary_get_uint64(reply, "host-pid");
    int input = xpc_dictionary_dup_fd(reply, "stdin");
    int output = xpc_dictionary_dup_fd(reply, "stdout");
    // Closing the app's control pipe must release its last writer.
    reply = nil;
    require(producer_pid > 0 && input >= 0 && output >= 0, "exact child PID and private pipes");
    if (candidate) {
        uint8_t opening[40] = {'C', 'A', 'T', 'E', 'B', 0, BROWSER_PROTOCOL_VERSION, 'H'};
        arc4random_buf(opening + 8, sizeof(opening) - 8);
        write_request(input, opening, sizeof(opening));
        uint8_t accepted[sizeof(opening)];
        read_reply(output, accepted, sizeof(accepted));
        opening[7] = 'A';
        require(memcmp(opening, accepted, sizeof(opening)) == 0, "nonce-bound browser bootstrap");
        printf("Browser control protocol version %u verified.\n", (unsigned)accepted[6]);
        if (CHECK_ROUTED_FRAMES) {
            if (CHECK_PDF_FRAMES) {
                check_pdf_frames(input, output, endpoint, producer_pid);
            } else if (test != OrdinaryLaunch) {
                check_website_storage(input, output, endpoint, producer_pid, test);
            } else if (CHECK_FORCE_RELOAD) {
                check_force_reload(input, output, endpoint, producer_pid);
            } else if (CHECK_PAGE_CONTROLS) {
                check_page_controls(input, output, endpoint, producer_pid);
            } else if (CHECK_WORKFLOW_ISOLATION) {
                check_workflow_isolation(input, output, endpoint, producer_pid);
            } else if (CHECK_MEMORY_RETENTION) {
                check_memory_retention(input, output, endpoint, producer_pid);
            } else if (CHECK_SHADOW_LIFECYCLE) {
                check_shadow_lifecycle(input, output, endpoint, producer_pid);
            } else if (CHECK_KEYBOARD) {
                check_keyboard(input, output, endpoint, producer_pid);
            } else if (getenv("CATE_FIXTURE_LOADING_STARTED_FD") != NULL) {
                check_loading_retirement(input, output, endpoint, producer_pid);
            } else if (CHECK_NAVIGATION) {
                check_link_navigation(input, output, endpoint, producer_pid);
            } else if (CHECK_CLICK) {
                check_click(input, output, endpoint, producer_pid);
            } else if (CHECK_SCROLL) {
                check_scroll(input, output, endpoint, producer_pid);
            } else if (CHECK_CHANGED_PAINT) {
                check_changed_paint(input, output, endpoint, producer_pid);
            } else {
                check_routed_pages(input, output, endpoint, producer_pid);
            }
        } else if (CHECK_FRAME_LIFECYCLE) {
            check_frame_lifecycle(input, output, endpoint, producer_pid);
        } else {
            const uint8_t render = 8;
            probe_request(input, output, &render, sizeof(render), 0);
            IOSurfaceRef surface = import_surface(endpoint, producer_pid, 0);
            servo_witness(surface, false);
            CFRelease(surface);
        }
    } else {
        IOSurfaceRef surface = import_surface(endpoint, producer_pid, 0);
        metal_witness(surface);
        CFRelease(surface);
    }
    close(input);
    close(output);

    xpc_object_t wait = xpc_dictionary_create(NULL, NULL, 0);
    xpc_dictionary_set_string(wait, "op", "wait");
    xpc_object_t exited = xpc_connection_send_message_with_reply_sync(broker, wait);
    require(xpc_get_type(exited) == XPC_TYPE_DICTIONARY && xpc_dictionary_get_bool(exited, "exited"),
            "host exited cleanly after private stdin EOF");
    xpc_connection_cancel(broker);
    mach_ok(mach_port_deallocate(mach_task_self(), endpoint), "release app-local Mach send right");
    mach_ok(mach_port_mod_refs(mach_task_self(), endpoint, MACH_PORT_RIGHT_RECEIVE, -1),
            "release app-local Mach receive right");
    puts(candidate
        ? "Private XPC-launched Servo host exited cleanly after frame verification."
        : "Private XPC-launched CGL child transferred a 64x64 IOSurface; Metal matched all four pixels.");
    return true;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc == 2 && strcmp(argv[1], "--outside-bundle") == 0) {
            require(!run_case(false, OrdinaryLaunch), "unbundled client cannot connect");
            puts("The unbundled fixture executable could not connect to the private XPC service.");
            return 0;
        }
        require(argc == 1 && run_case(false, OrdinaryLaunch), "run signed embedded broker CGL control");
        if (CHECK_WEBSITE_STORAGE) {
            require(run_case(true, SeedStorage), "seed the private browser profile");
            require(run_case(true, ReopenStorage), "reopen the same private browser profile");
            require(run_case(true, IsolatedStorage), "check a separate private browser profile");
        } else if (HOST_PATH[0] != '\0') {
            require(run_case(true, OrdinaryLaunch), "run real Servo browser host over normal IPC");
        }
    }
    return 0;
}
#endif
