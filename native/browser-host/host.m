#import "host.h"
#import <AppKit/AppKit.h>
#import <CoreVideo/CoreVideo.h>
#import <IOSurface/IOSurfaceRef.h>
#import <Metal/Metal.h>
#import <Security/Security.h>
#include <mach/mach.h>
#include <objc/runtime.h>

@protocol CrAppProtocol
- (BOOL)isHandlingSendEvent;
@end
@protocol CrAppControlProtocol <CrAppProtocol>
- (void)setHandlingSendEvent:(BOOL)handling;
@end
@protocol CefAppProtocol <CrAppControlProtocol>
@end

@interface CateHostApplication : NSApplication <CefAppProtocol>
@end

@implementation CateHostApplication {
    BOOL _handling;
}
- (BOOL)isHandlingSendEvent {
    return _handling;
}
- (void)setHandlingSendEvent:(BOOL)handling {
    _handling = handling;
}
- (void)sendEvent:(NSEvent *)event {
    BOOL before = _handling;
    _handling = YES;
    [super sendEvent:event];
    _handling = before;
}
// A page never brings the host or its windows to the front.
- (void)activateIgnoringOtherApps:(BOOL)flag {
    (void)flag;
}
- (void)activate {
}
@end

bool cate_host_signed_by_a_team(void) {
    SecCodeRef running = NULL;
    SecRequirementRef rule = NULL;
    bool valid = SecCodeCopySelf(kSecCSDefaultFlags, &running) == errSecSuccess &&
        SecRequirementCreateWithString(
            CFSTR("anchor apple generic and certificate leaf[subject.OU] exists"),
            kSecCSDefaultFlags, &rule) == errSecSuccess &&
        SecCodeCheckValidity(running, kSecCSDefaultFlags, rule) == errSecSuccess;
    if (rule) CFRelease(rule);
    if (running) CFRelease(running);
    return valid;
}

bool cate_host_language(char *name, size_t capacity) {
    @autoreleasepool {
        NSString *first = NSLocale.preferredLanguages.firstObject;
        return first && [first getCString:name maxLength:capacity encoding:NSASCIIStringEncoding];
    }
}

static NSPasteboard *own;

static NSPasteboard *own_pasteboard(id type, SEL command) {
    (void)type;
    (void)command;
    return own;
}

void cate_host_prepare(void) {
    @autoreleasepool {
        own = [NSPasteboard pasteboardWithUniqueName];
        // Chromium asks AppKit for the person's clipboard. Here it finds one
        // that only holds what the desktop lends for a key press.
        Method general = class_getClassMethod(NSPasteboard.class, @selector(generalPasteboard));
        method_setImplementation(general, (IMP)own_pasteboard);
        [CateHostApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
    }
}

int64_t cate_host_pasteboard_read(uint8_t *text, size_t capacity) {
    @autoreleasepool {
        NSString *found = [own stringForType:NSPasteboardTypeString];
        if (!found) return -1;
        NSData *bytes = [found dataUsingEncoding:NSUTF8StringEncoding allowLossyConversion:YES];
        if (text) memcpy(text, bytes.bytes, MIN(capacity, bytes.length));
        return (int64_t)bytes.length;
    }
}

void cate_host_pasteboard_write(const uint8_t *text, size_t length) {
    @autoreleasepool {
        [own clearContents];
        if (!text) return;
        NSString *lent = [[NSString alloc] initWithBytes:text
                                                  length:length
                                                encoding:NSUTF8StringEncoding];
        if (lent) [own setString:lent forType:NSPasteboardTypeString];
    }
}

void cate_host_pasteboard_files(const uint8_t *paths, size_t length) {
    @autoreleasepool {
        [own clearContents];
        NSString *all = [[NSString alloc] initWithBytes:paths
                                                 length:length
                                               encoding:NSUTF8StringEncoding];
        NSMutableArray<NSURL *> *files = [NSMutableArray array];
        for (NSString *path in [all componentsSeparatedByString:@"\0"]) {
            [files addObject:[NSURL fileURLWithPath:path]];
        }
        [own writeObjects:files];
    }
}

void cate_host_pasteboard_picture(const uint8_t *path, size_t length) {
    @autoreleasepool {
        [own clearContents];
        NSString *name = [[NSString alloc] initWithBytes:path
                                                  length:length
                                                encoding:NSUTF8StringEncoding];
        NSData *data = name ? [NSData dataWithContentsOfFile:name] : nil;
        NSBitmapImageRep *picture = data ? [NSBitmapImageRep imageRepWithData:data] : nil;
        NSData *png = [picture representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        if (png) [own setData:png forType:NSPasteboardTypePNG];
    }
}

int64_t cate_host_pasteboard_changes(void) {
    return own.changeCount;
}

enum { Pictures = 6, None = -1, NumberedSurface = 4, SendTimeoutMs = 1000 };

typedef struct {
    IOSurfaceRef surface;
    void *texture;
    uint32_t width;
    uint32_t height;
} PagePicture;

struct CateHostPictures {
    PagePicture pictures[Pictures];
    int newest;
};

typedef struct {
    mach_msg_header_t header;
    mach_msg_body_t body;
    mach_msg_port_descriptor_t right;
    uint8_t sequence[8];
} SurfaceMessage;

_Static_assert(sizeof(SurfaceMessage) == 48, "numbered browser Mach message ABI");

static id<MTLDevice> device(void) {
    static id<MTLDevice> shared;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ shared = MTLCreateSystemDefaultDevice(); });
    return shared;
}

static id<MTLTexture> texture(IOSurfaceRef surface, uint32_t width, uint32_t height,
                              MTLTextureUsage usage) {
    MTLTextureDescriptor *form =
        [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm
                                                           width:width
                                                          height:height
                                                       mipmapped:NO];
    form.usage = usage;
    form.storageMode = MTLStorageModeShared;
    return [device() newTextureWithDescriptor:form iosurface:surface plane:0];
}

static void drop(PagePicture *picture) {
    if (picture->texture) CFRelease(picture->texture);
    if (picture->surface) CFRelease(picture->surface);
    *picture = (PagePicture){0};
}

static bool fit(PagePicture *picture, uint32_t width, uint32_t height) {
    if (picture->surface && picture->width == width && picture->height == height) return true;
    drop(picture);
    size_t row = IOSurfaceAlignProperty(kIOSurfaceBytesPerRow, (size_t)width * 4);
    NSDictionary *form = @{
        (id)kIOSurfaceWidth : @(width),
        (id)kIOSurfaceHeight : @(height),
        (id)kIOSurfaceBytesPerElement : @4,
        (id)kIOSurfaceBytesPerRow : @(row),
        (id)kIOSurfacePixelFormat : @(kCVPixelFormatType_32BGRA),
    };
    IOSurfaceRef surface = IOSurfaceCreate((__bridge CFDictionaryRef)form);
    if (!surface) return false;
    id<MTLTexture> target = texture(surface, width, height, MTLTextureUsageShaderRead);
    if (!target) {
        CFRelease(surface);
        return false;
    }
    *picture = (PagePicture){surface, (void *)CFBridgingRetain(target), width, height};
    return true;
}

// Copies on the GPU and waits until it is done.
static bool blit(id<MTLTexture> from, MTLRegion part, const PagePicture *to, uint32_t x,
                 uint32_t y) {
    static id<MTLCommandQueue> queue;
    if (!queue) queue = [device() newCommandQueue];
    id<MTLCommandBuffer> command = [queue commandBuffer];
    id<MTLBlitCommandEncoder> copy = [command blitCommandEncoder];
    if (!copy) return false;
    [copy copyFromTexture:from
              sourceSlice:0
              sourceLevel:0
             sourceOrigin:part.origin
               sourceSize:part.size
                toTexture:(__bridge id<MTLTexture>)to->texture
         destinationSlice:0
         destinationLevel:0
        destinationOrigin:MTLOriginMake(x, y, 0)];
    [copy endEncoding];
    [command commit];
    [command waitUntilCompleted];
    return command.status == MTLCommandBufferStatusCompleted;
}

CateHostPictures *cate_host_pictures_create(void) {
    CateHostPictures *pictures = calloc(1, sizeof(*pictures));
    if (pictures) pictures->newest = None;
    return pictures;
}

void cate_host_pictures_destroy(CateHostPictures *pictures) {
    if (!pictures) return;
    for (int index = 0; index < Pictures; index++) drop(&pictures->pictures[index]);
    free(pictures);
}

// One that nobody reads. macOS counts a surface as in use while a port to it is
// on its way and while a pixel buffer of any process holds it, so also until the
// graphics chip has drawn the desktop's last frame with it. Were all in use, the
// newest would tear rather than get lost.
static int unused(const CateHostPictures *pictures) {
    for (int index = 0; index < Pictures; index++) {
        IOSurfaceRef surface = pictures->pictures[index].surface;
        if (index != pictures->newest && (!surface || !IOSurfaceIsInUse(surface))) return index;
    }
    return pictures->newest;
}

bool cate_host_pictures_copy(CateHostPictures *pictures, void *source, uint32_t width,
                             uint32_t height) {
    @autoreleasepool {
        IOSurfaceRef surface = source;
        if (!surface || !width || !height || IOSurfaceGetWidth(surface) < width
            || IOSurfaceGetHeight(surface) < height
            || IOSurfaceGetPixelFormat(surface) != kCVPixelFormatType_32BGRA) {
            return false;
        }
        int free = unused(pictures);
        PagePicture *picture = &pictures->pictures[free];
        if (!fit(picture, width, height)) return false;
        id<MTLTexture> from = texture(surface, (uint32_t)IOSurfaceGetWidth(surface),
                                      (uint32_t)IOSurfaceGetHeight(surface),
                                      MTLTextureUsageShaderRead);
        MTLRegion all = MTLRegionMake2D(0, 0, width, height);
        if (!from || !blit(from, all, picture, 0, 0)) return false;
        pictures->newest = free;
        return true;
    }
}

void cate_host_pictures_cover(CateHostPictures *pictures, const CateHostPictures *above, int32_t x,
                              int32_t y) {
    @autoreleasepool {
        if (pictures->newest == None || above->newest == None) return;
        const PagePicture *page = &pictures->pictures[pictures->newest];
        const PagePicture *over = &above->pictures[above->newest];
        int64_t left = MAX(x, 0), top = MAX(y, 0);
        int64_t right = MIN((int64_t)x + over->width, page->width);
        int64_t bottom = MIN((int64_t)y + over->height, page->height);
        if (left >= right || top >= bottom) return;
        MTLRegion part = MTLRegionMake2D(left - x, top - y, right - left, bottom - top);
        blit((__bridge id<MTLTexture>)over->texture, part, page, (uint32_t)left, (uint32_t)top);
    }
}

void *cate_host_pictures_newest(const CateHostPictures *pictures) {
    return pictures->newest == None ? NULL : pictures->pictures[pictures->newest].surface;
}

// The private port the broker gave this process.
static mach_port_t desktop_port(void) {
    static mach_port_t port = MACH_PORT_NULL;
    if (port != MACH_PORT_NULL) return port;
    mach_port_array_t ports = NULL;
    mach_msg_type_number_t count = 0;
    if (mach_ports_lookup(mach_task_self(), &ports, &count) != KERN_SUCCESS) return port;
    for (mach_msg_type_number_t index = 0; index < count; index++) {
        if (index == SERVICE_SLOT) {
            port = ports[index];
        } else if (MACH_PORT_VALID(ports[index])) {
            mach_port_deallocate(mach_task_self(), ports[index]);
        }
    }
    vm_deallocate(mach_task_self(), (vm_address_t)ports, sizeof(*ports) * count);
    return port;
}

bool cate_host_pictures_publish(CateHostPictures *pictures, uint64_t sequence) {
    if (pictures->newest == None) return false;
    mach_port_t port = desktop_port();
    if (!MACH_PORT_VALID(port)) return false;
    mach_port_t right = IOSurfaceCreateMachPort(pictures->pictures[pictures->newest].surface);
    if (!MACH_PORT_VALID(right)) return false;
    SurfaceMessage message = {
        .header = {
            .msgh_bits = MACH_MSGH_BITS_COMPLEX | MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0),
            .msgh_size = sizeof(message),
            .msgh_remote_port = port,
            .msgh_id = NumberedSurface,
        },
        .body = {.msgh_descriptor_count = 1},
        .right = {
            .name = right,
            .disposition = MACH_MSG_TYPE_MOVE_SEND,
            .type = MACH_MSG_PORT_DESCRIPTOR,
        },
    };
    for (size_t index = 0; index < sizeof(message.sequence); index++) {
        message.sequence[index] = (uint8_t)(sequence >> (56 - 8 * index));
    }
    if (mach_msg(&message.header, MACH_SEND_MSG | MACH_SEND_TIMEOUT, sizeof(message), 0,
                 MACH_PORT_NULL, SendTimeoutMs, MACH_PORT_NULL) != MACH_MSG_SUCCESS) {
        mach_msg_destroy(&message.header);
        return false;
    }
    return true;
}
