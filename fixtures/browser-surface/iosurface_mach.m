#define GL_SILENCE_DEPRECATION
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#import <IOSurface/IOSurface.h>
#import <Metal/Metal.h>
#import <OpenGL/OpenGL.h>
#import <OpenGL/gl3.h>
#include <bsm/libbsm.h>
#include <mach/mach.h>
#include <signal.h>
#include <spawn.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

enum { Width = 64, Height = 64, RowBytes = Width * 4, DeadlineMs = 15000 };
enum { PublishSurface = 3 };
static const uint8_t samples[4][4] = {
    {29, 103, 187, 255}, {241, 169, 43, 255}, {123, 11, 71, 255}, {19, 199, 83, 255},
};
static pid_t child_pid;

typedef struct {
    mach_msg_header_t header;
    mach_msg_body_t body;
    mach_msg_port_descriptor_t port;
} PortMessage;

typedef union {
    PortMessage message;
    uint8_t bytes[sizeof(PortMessage) + sizeof(uint64_t) + MAX_TRAILER_SIZE];
} ReceiveBuffer;

static void require(bool ok, const char *operation) {
    if (!ok) {
        fprintf(stderr, "IOSurface fixture failed at %s\n", operation);
        exit(1);
    }
}

static void mach_ok(kern_return_t status, const char *operation) {
    if (status != KERN_SUCCESS) {
        fprintf(stderr, "%s: %s (0x%x)\n", operation, mach_error_string(status), status);
        exit(1);
    }
}

static mach_port_t receive_port(void) {
    mach_port_t name;
    mach_ok(mach_port_allocate(mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &name),
            "allocate private receive right");
    return name;
}

static void receive(ReceiveBuffer *buffer, mach_port_t endpoint, mach_msg_id_t id,
                    size_t expected_size, pid_t sender) {
    mach_ok(mach_msg(&buffer->message.header,
                     MACH_RCV_MSG | MACH_RCV_TIMEOUT |
                         MACH_RCV_TRAILER_TYPE(MACH_MSG_TRAILER_FORMAT_0) |
                         MACH_RCV_TRAILER_ELEMENTS(MACH_RCV_TRAILER_AUDIT),
                     0, sizeof(*buffer), endpoint, DeadlineMs, MACH_PORT_NULL),
            "receive private Mach message");
    const mach_msg_header_t *header = &buffer->message.header;
    if (header->msgh_size != expected_size || header->msgh_id != id) {
        fprintf(stderr, "Unexpected Mach message id %d size %u, expected %d size %zu\n",
                header->msgh_id, header->msgh_size, id, expected_size);
        exit(1);
    }
    const mach_msg_audit_trailer_t *trailer = (const void *)(buffer->bytes + expected_size);
    require(trailer->msgh_trailer_type == MACH_MSG_TRAILER_FORMAT_0 &&
                trailer->msgh_trailer_size >= sizeof(*trailer) &&
                audit_token_to_pid(trailer->msgh_audit) == sender,
            "Mach message sender");
}

static void send_right(mach_port_t target, mach_port_t right_name) {
    PortMessage message = {0};
    message.header.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0) | MACH_MSGH_BITS_COMPLEX;
    message.header.msgh_size = sizeof(message);
    message.header.msgh_remote_port = target;
    message.header.msgh_id = PublishSurface;
    message.body.msgh_descriptor_count = 1;
    message.port.name = right_name;
    message.port.disposition = MACH_MSG_TYPE_COPY_SEND;
    message.port.type = MACH_MSG_PORT_DESCRIPTOR;
    mach_ok(mach_msg(&message.header, MACH_SEND_MSG | MACH_SEND_TIMEOUT, sizeof(message), 0,
                     MACH_PORT_NULL, DeadlineMs, MACH_PORT_NULL),
            "send private Mach right");
}

static mach_port_t received_right(const ReceiveBuffer *buffer) {
    const PortMessage *message = &buffer->message;
    require((message->header.msgh_bits & MACH_MSGH_BITS_COMPLEX) != 0 &&
                message->body.msgh_descriptor_count == 1 &&
                message->port.type == MACH_MSG_PORT_DESCRIPTOR &&
                message->port.disposition == MACH_MSG_TYPE_PORT_SEND &&
                MACH_PORT_VALID(message->port.name),
            "one transferred Mach send right");
    return message->port.name;
}

static GLuint bind_framebuffer(GLenum target, GLuint texture, GLenum texture_target) {
    GLuint framebuffer = 0;
    glGenFramebuffers(1, &framebuffer);
    glBindFramebuffer(target, framebuffer);
    glFramebufferTexture2D(target, GL_COLOR_ATTACHMENT0, texture_target, texture, 0);
    require(glCheckFramebufferStatus(target) == GL_FRAMEBUFFER_COMPLETE, "complete CGL framebuffer");
    return framebuffer;
}

static IOSurfaceRef render_surface(void) {
    NSDictionary *properties = @{
        (__bridge NSString *)kIOSurfaceWidth : @(Width),
        (__bridge NSString *)kIOSurfaceHeight : @(Height),
        (__bridge NSString *)kIOSurfaceBytesPerElement : @4,
        (__bridge NSString *)kIOSurfaceBytesPerRow : @(RowBytes),
        (__bridge NSString *)kIOSurfacePixelFormat : @(kCVPixelFormatType_32BGRA),
    };
    IOSurfaceRef surface = IOSurfaceCreate((__bridge CFDictionaryRef)properties);
    require(surface != NULL, "allocate non-global BGRA IOSurface");
    CGLPixelFormatAttribute format_options[] = {
        kCGLPFAOpenGLProfile, (CGLPixelFormatAttribute)kCGLOGLPVersion_3_2_Core,
        kCGLPFAAccelerated, kCGLPFAAllowOfflineRenderers, 0,
    };
    CGLPixelFormatObj format = NULL;
    CGLContextObj context = NULL;
    GLint count = 0;
    require(CGLChoosePixelFormat(format_options, &format, &count) == kCGLNoError &&
                format != NULL && count > 0,
            "choose CGL format");
    require(CGLCreateContext(format, NULL, &context) == kCGLNoError && context != NULL &&
                CGLSetCurrentContext(context) == kCGLNoError,
            "make producer CGL context current");
    CGLReleasePixelFormat(format);

    GLuint textures[2];
    glGenTextures(2, textures);
    glBindTexture(GL_TEXTURE_2D, textures[0]);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, Width, Height, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
    GLuint source = bind_framebuffer(GL_FRAMEBUFFER, textures[0], GL_TEXTURE_2D);
    glDisable(GL_DITHER);
    glEnable(GL_SCISSOR_TEST);
    for (size_t index = 0; index < 4; index++) {
        GLfloat color[4];
        for (size_t channel = 0; channel < 4; channel++) {
            color[channel] = samples[index][channel] / 255.0f;
        }
        glScissor(index % 2 * (Width / 2), index / 2 * (Height / 2), Width / 2, Height / 2);
        glClearBufferfv(GL_COLOR, 0, color);
    }
    glDisable(GL_SCISSOR_TEST);

    glBindTexture(GL_TEXTURE_RECTANGLE, textures[1]);
    require(CGLTexImageIOSurface2D(context, GL_TEXTURE_RECTANGLE, GL_RGBA8, Width, Height,
                                  GL_BGRA, GL_UNSIGNED_INT_8_8_8_8_REV, surface, 0) == kCGLNoError,
            "bind IOSurface as CGL texture");
    GLuint destination = bind_framebuffer(GL_DRAW_FRAMEBUFFER, textures[1], GL_TEXTURE_RECTANGLE);
    glBindFramebuffer(GL_READ_FRAMEBUFFER, source);
    glBlitFramebuffer(0, 0, Width, Height, 0, 0, Width, Height, GL_COLOR_BUFFER_BIT, GL_NEAREST);
    GLsync fence = glFenceSync(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
    require(fence != NULL, "insert producer completion fence");
    GLenum result = glClientWaitSync(fence, GL_SYNC_FLUSH_COMMANDS_BIT, 5000000000ULL);
    require((result == GL_ALREADY_SIGNALED || result == GL_CONDITION_SATISFIED) &&
                glGetError() == GL_NO_ERROR,
            "GPU finished writing the IOSurface");
    glDeleteSync(fence);
    GLuint framebuffers[] = {source, destination};
    glDeleteFramebuffers(2, framebuffers);
    glDeleteTextures(2, textures);
    CGLSetCurrentContext(NULL);
    CGLReleaseContext(context);
    return surface;
}

static void producer(void) {
    mach_port_array_t ports;
    mach_msg_type_number_t count;
    mach_ok(mach_ports_lookup(mach_task_self(), &ports, &count),
            "obtain inherited private endpoints");
    require(count == MACH_PORTS_SLOTS_USED, "expected inherited port slots");
    mach_port_t parent_endpoint = ports[SERVICE_SLOT];
    require(MACH_PORT_VALID(parent_endpoint), "inherited private endpoint is valid");
    for (mach_msg_type_number_t i = 0; i < count; i++) {
        if (i != SERVICE_SLOT && MACH_PORT_VALID(ports[i])) {
            mach_ok(mach_port_deallocate(mach_task_self(), ports[i]), "release inherited port copy");
        }
    }
    mach_ok(vm_deallocate(mach_task_self(), (vm_address_t)ports, sizeof(*ports) * count),
            "release inherited port list");

    IOSurfaceRef surface = render_surface();
    mach_port_t surface_right = IOSurfaceCreateMachPort(surface);
    require(MACH_PORT_VALID(surface_right), "create IOSurface send right");
    send_right(parent_endpoint, surface_right);
    mach_ok(mach_port_deallocate(mach_task_self(), surface_right), "release producer surface right");
    mach_ok(mach_port_deallocate(mach_task_self(), parent_endpoint), "release producer endpoint");
    CFRelease(surface);
}

static void metal_witness(IOSurfaceRef surface) {
    require(IOSurfaceGetWidth(surface) == Width && IOSurfaceGetHeight(surface) == Height &&
                IOSurfaceGetBytesPerRow(surface) == RowBytes &&
                IOSurfaceGetPixelFormat(surface) == kCVPixelFormatType_32BGRA,
            "receive exact IOSurface geometry and format");
    id<MTLDevice> device = MTLCreateSystemDefaultDevice();
    require(device != nil, "open Metal device");
    MTLTextureDescriptor *descriptor =
        [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm
                                                          width:Width height:Height mipmapped:NO];
    descriptor.storageMode = MTLStorageModeShared;
    id<MTLTexture> texture = [device newTextureWithDescriptor:descriptor iosurface:surface plane:0];
    id<MTLBuffer> witness = [device newBufferWithLength:RowBytes * Height
                                              options:MTLResourceStorageModeShared];
    id<MTLCommandQueue> commands = [device newCommandQueue];
    id<MTLCommandBuffer> transfer = [commands commandBuffer];
    id<MTLBlitCommandEncoder> blit = [transfer blitCommandEncoder];
    require(texture && witness && blit, "import the IOSurface into Metal");
    // The blit and its CPU-visible destination only witness the acceptance pixels.
    [blit copyFromTexture:texture sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0, 0, 0)
               sourceSize:MTLSizeMake(Width, Height, 1) toBuffer:witness destinationOffset:0
        destinationBytesPerRow:RowBytes destinationBytesPerImage:RowBytes * Height];
    [blit endEncoding];
    [transfer commit];
    [transfer waitUntilCompleted];
    require(transfer.status == MTLCommandBufferStatusCompleted, "Metal witnessed completed pixels");
    const uint8_t *pixels = witness.contents;
    for (size_t index = 0; index < 4; index++) {
        size_t x = (1 + 2 * (index % 2)) * Width / 4;
        size_t y = (1 + 2 * (index / 2)) * Height / 4;
        const uint8_t *rgba = samples[index];
        const uint8_t expected[] = {rgba[2], rgba[1], rgba[0], rgba[3]};
        require(memcmp(pixels + y * RowBytes + x * 4, expected, sizeof(expected)) == 0,
                "compare exact quadrant pixel in the same Metal texture");
    }
}

static void stop_child(void) {
    if (child_pid > 0) {
        kill(child_pid, SIGKILL);
        waitpid(child_pid, NULL, 0);
    }
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc == 2 && strcmp(argv[1], "--producer") == 0) {
            producer();
            return 0;
        }
        require(argc == 1 && argv[0][0] == '/', "launch the fixture by absolute path");
        mach_port_t endpoint = receive_port();
        mach_ok(mach_port_insert_right(mach_task_self(), endpoint, endpoint, MACH_MSG_TYPE_MAKE_SEND),
                "make private endpoint send right");
        mach_port_array_t ports;
        mach_msg_type_number_t count;
        mach_ok(mach_ports_lookup(mach_task_self(), &ports, &count),
                "obtain original registered ports");
        require(count == MACH_PORTS_SLOTS_USED && ports[SERVICE_SLOT] == MACH_PORT_NULL,
                "fixture inherited service slot must be vacant");
        // This single-purpose launcher starts exactly one process during registration.
        ports[SERVICE_SLOT] = endpoint;
        mach_ok(mach_ports_register(mach_task_self(), ports, count), "register private child endpoint");
        char *args[] = {argv[0], "--producer", NULL};
        char *private_environment[] = {NULL};
        atexit(stop_child);
        int spawned = posix_spawn(&child_pid, argv[0], NULL, NULL, args, private_environment);
        ports[SERVICE_SLOT] = MACH_PORT_NULL;
        mach_ok(mach_ports_register(mach_task_self(), ports, count), "restore original registered ports");
        for (mach_msg_type_number_t i = 0; i < count; i++) {
            if (MACH_PORT_VALID(ports[i])) {
                mach_ok(mach_port_deallocate(mach_task_self(), ports[i]), "release original port copy");
            }
        }
        mach_ok(vm_deallocate(mach_task_self(), (vm_address_t)ports, sizeof(*ports) * count),
                "release registered port list");
        require(spawned == 0, "spawn native fixture child");

        ReceiveBuffer frame = {0};
        receive(&frame, endpoint, PublishSurface, sizeof(PortMessage), child_pid);
        mach_port_t surface_right = received_right(&frame);
        IOSurfaceRef surface = IOSurfaceLookupFromMachPort(surface_right);
        require(surface != NULL, "import IOSurface right from exact producer");
        mach_ok(mach_port_deallocate(mach_task_self(), surface_right), "release received surface right");
        mach_ok(mach_port_deallocate(mach_task_self(), endpoint), "release local endpoint send right");
        mach_ok(mach_port_mod_refs(mach_task_self(), endpoint, MACH_PORT_RIGHT_RECEIVE, -1),
                "close private consumer endpoint");
        metal_witness(surface);
        CFRelease(surface);

        int status = 0;
        require(waitpid(child_pid, &status, 0) == child_pid, "reap fixture producer");
        child_pid = 0;
        require(WIFEXITED(status) && WEXITSTATUS(status) == 0, "producer exited normally");
        puts("Private IOSurface Mach right transferred a 64×64 CGL frame to Metal with all four expected pixels.");
    }
    return 0;
}
