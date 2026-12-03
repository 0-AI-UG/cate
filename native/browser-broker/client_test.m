// Exercise the native decoder without requiring release signing credentials.
#include "client.m"
#include <stdio.h>
#include <stdlib.h>

static void require(bool condition, const char *message) {
    if (!condition) {
        fprintf(stderr, "%s\n", message);
        exit(EXIT_FAILURE);
    }
}

static void send_surface(mach_port_t endpoint, IOSurfaceRef surface, uint64_t sequence) {
    mach_port_t send = IOSurfaceCreateMachPort(surface);
    require(MACH_PORT_VALID(send), "private IOSurface right missing");
    SurfaceMessage wire = {0};
    wire.header.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0) | MACH_MSGH_BITS_COMPLEX;
    wire.header.msgh_size = sizeof(wire);
    wire.header.msgh_remote_port = endpoint;
    wire.header.msgh_id = NumberedSurface;
    wire.body.msgh_descriptor_count = 1;
    wire.right.name = send;
    wire.right.disposition = MACH_MSG_TYPE_COPY_SEND;
    wire.right.type = MACH_MSG_PORT_DESCRIPTOR;
    for (size_t i = sizeof(wire.sequence); i > 0; i--) {
        wire.sequence[i - 1] = (uint8_t)sequence;
        sequence >>= 8;
    }
    require(mach_msg(&wire.header, MACH_SEND_MSG | MACH_SEND_TIMEOUT, sizeof(wire), 0,
                MACH_PORT_NULL, 1000, MACH_PORT_NULL) == MACH_MSG_SUCCESS,
            "cannot enqueue numbered Mach frame");
    require(mach_port_deallocate(mach_task_self(), send) == KERN_SUCCESS, "send right leaked");
}

static void test_frames(void) {
    mach_port_t endpoint = MACH_PORT_NULL;
    require(mach_port_allocate(mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &endpoint) == KERN_SUCCESS
        && mach_port_insert_right(mach_task_self(), endpoint, endpoint, MACH_MSG_TYPE_MAKE_SEND)
            == KERN_SUCCESS, "cannot prepare private Mach endpoint");
    IOSurfaceRef surface = IOSurfaceCreate((__bridge CFDictionaryRef)@{
        (__bridge NSString *)kIOSurfaceWidth : @64,
        (__bridge NSString *)kIOSurfaceHeight : @64,
        (__bridge NSString *)kIOSurfaceBytesPerElement : @4,
        (__bridge NSString *)kIOSurfaceBytesPerRow : @256,
        (__bridge NSString *)kIOSurfacePixelFormat : @(kCVPixelFormatType_32BGRA),
    });
    require(surface != NULL, "local IOSurface allocation failed");

    uint64_t sequence = UINT64_C(0x0102030405060708);
    CateBrowserFrame frame = {0};
    send_surface(endpoint, surface, sequence);
    require(receive_frame(endpoint, getpid(), sequence + 1, 64, 64, &frame) == EPROTO &&
                frame.surface == NULL, "accepted the wrong pipe sequence");
    send_surface(endpoint, surface, sequence);
    require(receive_frame(endpoint, getppid(), sequence, 64, 64, &frame) == EPROTO &&
                frame.surface == NULL, "accepted the wrong kernel sender PID");
    send_surface(endpoint, surface, sequence);
    require(receive_frame(endpoint, getpid(), sequence, 32, 64, &frame) == EPROTO &&
                frame.surface == NULL, "accepted the wrong IOSurface geometry");
    send_surface(endpoint, surface, sequence);
    require(receive_frame(endpoint, getpid(), sequence, 64, 64, &frame) == 0 &&
                frame.surface && frame.sequence == sequence && frame.width == 64 &&
                frame.height == 64 && frame.bytes_per_row == 256 &&
                frame.pixel_format == kCVPixelFormatType_32BGRA,
            "rejected the exact numbered private frame");
    CFRelease(frame.surface);
    CFRelease(surface);
    require(mach_port_deallocate(mach_task_self(), endpoint) == KERN_SUCCESS &&
        mach_port_mod_refs(mach_task_self(), endpoint, MACH_PORT_RIGHT_RECEIVE, -1) == KERN_SUCCESS,
        "receiver rights leaked");
}

int main(void) {
    @autoreleasepool {
        CateBrowserBrokerClient *client = NULL;
        require(cate_browser_broker_client_create(&client) == EACCES && !client,
                "unbundled client acquired broker authority");
        puts("Standalone client rejected missing signed Cate app identity.");
        test_frames();
        puts("Native Mach decoder rejected wrong PID, sequence and geometry, then imported the exact BGRA surface.");
    }
    return 0;
}
