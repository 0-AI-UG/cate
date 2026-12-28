#import "client.h"
#include "signing.h"
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#import <Security/Security.h>
#import <xpc/xpc.h>
#include <bsm/libbsm.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <mach/mach.h>
#include <signal.h>
#include <stddef.h>
#include <sys/stat.h>
#include <unistd.h>

static NSString *const appID = @"com.cate.app.beta";
static const char brokerID[] = "com.cate.app.beta.browser-broker";
enum { NumberedSurface = 4, SurfaceTimeoutMs = 5000, MaxSide = 4096 };

typedef struct {
    mach_msg_header_t header;
    mach_msg_body_t body;
    mach_msg_port_descriptor_t right;
    uint8_t sequence[8];
} SurfaceMessage;

_Static_assert(sizeof(SurfaceMessage) == 48 && offsetof(SurfaceMessage, sequence) == 40,
               "numbered browser Mach message ABI");

static NSString *broker_requirement(void) {
    NSBundle *app = NSBundle.mainBundle;
    if (![app.bundleIdentifier isEqualToString:appID]) return nil;
    SecCodeRef running = NULL;
    SecStaticCodeRef code = NULL;
    CFDictionaryRef info = NULL;
    if (SecCodeCopySelf(kSecCSDefaultFlags, &running) != errSecSuccess) return nil;
    BOOL found = SecCodeCopyStaticCode(running, kSecCSDefaultFlags, &code) == errSecSuccess &&
        SecCodeCopySigningInformation(code, kSecCSSigningInformation, &info) == errSecSuccess;
    NSString *team = ((__bridge NSDictionary *)info)[(__bridge NSString *)kSecCodeInfoTeamIdentifier];
    NSCharacterSet *other = [[NSCharacterSet characterSetWithCharactersInString:
        @"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"] invertedSet];
    SecRequirementRef self = NULL;
    if (found && [team isKindOfClass:NSString.class] && team.length == 10 &&
        [team rangeOfCharacterFromSet:other].location == NSNotFound) {
        NSString *rule = [NSString stringWithFormat:
            @"anchor apple generic and identifier \"%@\" and certificate leaf[subject.OU] = \"%@\"",
            appID, team];
        found = SecRequirementCreateWithString((__bridge CFStringRef)rule, kSecCSDefaultFlags, &self)
            == errSecSuccess && SecCodeCheckValidity(running, kSecCSDefaultFlags, self) == errSecSuccess;
    } else {
        found = NO;
    }
    NSString *requirement = found ? [NSString stringWithFormat:
        @"anchor apple generic and identifier \"%s\" and certificate leaf[subject.OU] = \"%@\"",
        brokerID, team] : nil;
    if (self) CFRelease(self);
    if (info) CFRelease(info);
    if (code) CFRelease(code);
    CFRelease(running);
    return requirement;
}

static dispatch_queue_t worker(void) {
    return dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0);
}

static int receive_frame(mach_port_t endpoint, pid_t pid, uint64_t sequence,
                         uint32_t width, uint32_t height, CateBrowserFrame *frame) {
    union {
        SurfaceMessage message;
        uint8_t bytes[sizeof(SurfaceMessage) + MAX_TRAILER_SIZE];
    } packet = {0};
    mach_msg_return_t status = mach_msg(
        &packet.message.header,
        MACH_RCV_MSG | MACH_RCV_TIMEOUT | MACH_RCV_TRAILER_TYPE(MACH_MSG_TRAILER_FORMAT_0) |
            MACH_RCV_TRAILER_ELEMENTS(MACH_RCV_TRAILER_AUDIT),
        0, sizeof(packet), endpoint, SurfaceTimeoutMs, MACH_PORT_NULL);
    if (status != MACH_MSG_SUCCESS) return status == MACH_RCV_TIMED_OUT ? ETIMEDOUT : EPROTO;

    SurfaceMessage *message = &packet.message;
    const mach_msg_audit_trailer_t *audit = (const void *)(packet.bytes + sizeof(*message));
    uint64_t numbered = 0;
    for (size_t i = 0; i < sizeof(message->sequence); i++) {
        numbered = (numbered << 8) | message->sequence[i];
    }
    const mach_msg_header_t *header = &message->header;
    bool matched = header->msgh_size == sizeof(*message) && header->msgh_id == NumberedSurface &&
        (header->msgh_bits & MACH_MSGH_BITS_COMPLEX) != 0 &&
        header->msgh_remote_port == MACH_PORT_NULL &&
        message->body.msgh_descriptor_count == 1 &&
        message->right.type == MACH_MSG_PORT_DESCRIPTOR &&
        message->right.disposition == MACH_MSG_TYPE_PORT_SEND &&
        MACH_PORT_VALID(message->right.name) &&
        audit->msgh_trailer_type == MACH_MSG_TRAILER_FORMAT_0 &&
        audit->msgh_trailer_size >= sizeof(*audit) && audit_token_to_pid(audit->msgh_audit) == pid &&
        numbered == sequence;
    IOSurfaceRef surface = matched ? IOSurfaceLookupFromMachPort(message->right.name) : NULL;
    // Until the caller lets go of it, the host draws nothing else into it. The
    // port held that so far.
    if (surface) IOSurfaceIncrementUseCount(surface);
    mach_msg_destroy(&message->header);
    if (!surface) return EPROTO;

    size_t row = IOSurfaceGetBytesPerRow(surface);
    size_t allocation = IOSurfaceGetAllocSize(surface);
    uint32_t format = IOSurfaceGetPixelFormat(surface);
    if (IOSurfaceGetWidth(surface) != width || IOSurfaceGetHeight(surface) != height ||
        IOSurfaceGetPlaneCount(surface) != 0 || IOSurfaceGetBytesPerElement(surface) != 4 ||
        format != kCVPixelFormatType_32BGRA || row < (size_t)width * 4 || row > MaxSide * 4 ||
        row > allocation / height) {
        IOSurfaceDecrementUseCount(surface);
        CFRelease(surface);
        return EPROTO;
    }
    *frame = (CateBrowserFrame){surface, sequence, width, height, (uint32_t)row, format};
    return 0;
}

static int reply_status(xpc_object_t reply) {
    if (reply == XPC_ERROR_PEER_CODE_SIGNING_REQUIREMENT) return EACCES;
    if (xpc_get_type(reply) != XPC_TYPE_DICTIONARY) return ENOTCONN;
    xpc_object_t status = xpc_dictionary_get_value(reply, "status");
    if (!status || xpc_get_type(status) != XPC_TYPE_UINT64) return EPROTO;
    uint64_t code = xpc_uint64_get_value(status);
    return code <= INT_MAX ? (int)code : EPROTO;
}

static bool valid_pipe(int fd, int direction) {
    struct stat info;
    int flags = fcntl(fd, F_GETFL);
    return flags >= 0 && (flags & O_ACCMODE) == direction &&
        fstat(fd, &info) == 0 && S_ISFIFO(info.st_mode) && fcntl(fd, F_SETFD, FD_CLOEXEC) == 0;
}

@interface BrowserBrokerClient : NSObject
@property(nonatomic, readonly) dispatch_queue_t queue;
- (instancetype)initWithRequirement:(NSString *)requirement executable:(NSString *)executable
                              error:(int *)error;
- (void)retire;
- (void)launch:(xpc_object_t)request callback:(CateBrowserLaunchCallback)callback context:(void *)context;
- (void)launchAuthenticated:(xpc_object_t)request callback:(CateBrowserLaunchCallback)callback
                   context:(void *)context;
- (void)wait:(CateBrowserExitCallback)callback context:(void *)context;
- (void)terminate:(CateBrowserStatusCallback)callback context:(void *)context;
- (void)receive:(uint64_t)sequence width:(uint32_t)width height:(uint32_t)height
       callback:(CateBrowserFrameCallback)callback context:(void *)context;
@end

@implementation BrowserBrokerClient {
    xpc_connection_t _connection;
    NSString *_peerRequirement;
    NSString *_peerExecutable;
    mach_port_t _endpoint;
    pid_t _pid;
    uint64_t _lastSequence;
    bool _started;
    bool _closed;
    bool _receiving;
    bool _waitPending;
}

- (instancetype)initWithRequirement:(NSString *)requirement executable:(NSString *)executable
                              error:(int *)error {
    self = [super init];
    if (!self) { *error = ENOMEM; return nil; }
    _peerRequirement = requirement;
    _peerExecutable = executable;
    _queue = dispatch_queue_create("com.cate.app.beta.browser-broker.client", DISPATCH_QUEUE_SERIAL);
    if (mach_port_allocate(mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &_endpoint) != KERN_SUCCESS) {
        *error = ENOMEM;
        return nil;
    }
    if (mach_port_insert_right(mach_task_self(), _endpoint, _endpoint, MACH_MSG_TYPE_MAKE_SEND)
            != KERN_SUCCESS) {
        mach_port_mod_refs(mach_task_self(), _endpoint, MACH_PORT_RIGHT_RECEIVE, -1);
        _endpoint = MACH_PORT_NULL;
        *error = EIO;
        return nil;
    }
    _connection = xpc_connection_create(brokerID, _queue);
    if (xpc_connection_set_peer_code_signing_requirement(_connection, requirement.UTF8String) != 0) {
        xpc_connection_set_event_handler(_connection, ^(xpc_object_t event) { (void)event; });
        xpc_connection_activate(_connection);
        xpc_connection_cancel(_connection);
        *error = EACCES;
        return nil;
    }
    // Outstanding requests observe their own XPC error replies.
    xpc_connection_set_event_handler(_connection, ^(xpc_object_t event) { (void)event; });
    xpc_connection_activate(_connection);
    return self;
}

- (void)dealloc {
    if (MACH_PORT_VALID(_endpoint)) {
        mach_port_deallocate(mach_task_self(), _endpoint);
        mach_port_mod_refs(mach_task_self(), _endpoint, MACH_PORT_RIGHT_RECEIVE, -1);
    }
}

- (void)retire {
    if (_closed) return;
    _closed = true;
    xpc_connection_cancel(_connection);
}

- (void)exchange:(xpc_object_t)request bounded:(bool)bounded
       complete:(void (^)(xpc_object_t, int))complete {
    if (_closed) {
        complete(NULL, ECANCELED);
        return;
    }
    __block bool finished = false;
    xpc_connection_send_message_with_reply(_connection, request, _queue, ^(xpc_object_t reply) {
        if (finished) return;
        finished = true;
        if (!self->_closed && self->_peerExecutable && xpc_get_type(reply) == XPC_TYPE_DICTIONARY
            && !cate_verify_adhoc_message(reply, self->_peerRequirement, self->_peerExecutable)) {
            [self retire];
            complete(NULL, EACCES);
            return;
        }
        int status = self->_closed ? ECANCELED : reply_status(reply);
        if (status == ENOTCONN || status == EPROTO) [self retire];
        complete(reply, status);
    });
    if (bounded) {
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC), _queue, ^{
            if (finished) return;
            finished = true;
            [self retire];
            complete(NULL, ETIMEDOUT);
        });
    }
}

- (void)launch:(xpc_object_t)request callback:(CateBrowserLaunchCallback)callback context:(void *)context {
    if (_started) {
        dispatch_async(worker(), ^{ callback(context, EALREADY, (CateBrowserLaunch){0, -1, -1, -1, -1}); });
        return;
    }
    _started = true;
    if (_peerExecutable) {
        xpc_object_t hello = xpc_dictionary_create(NULL, NULL, 0);
        xpc_dictionary_set_string(hello, "op", "authenticate");
        [self exchange:hello bounded:true complete:^(xpc_object_t reply, int error) {
            (void)reply;
            if (error) {
                [self retire];
                dispatch_async(worker(), ^{ callback(context, error, (CateBrowserLaunch){0, -1, -1, -1, -1}); });
                return;
            }
            [self launchAuthenticated:request callback:callback context:context];
        }];
    } else {
        [self launchAuthenticated:request callback:callback context:context];
    }
}

- (void)launchAuthenticated:(xpc_object_t)request callback:(CateBrowserLaunchCallback)callback
                   context:(void *)context {
    if (xpc_dictionary_get_bool(request, "surface-probe")) {
        xpc_dictionary_set_mach_send(request, "private-endpoint", _endpoint);
    }
    [self exchange:request bounded:true complete:^(xpc_object_t reply, int error) {
        CateBrowserLaunch launch = {0, -1, -1, -1, -1};
        if (!error) {
            uint64_t pid = xpc_dictionary_get_uint64(reply, "host-pid");
            int input = xpc_dictionary_dup_fd(reply, "stdin");
            int output = xpc_dictionary_dup_fd(reply, "stdout");
            int diagnostics = xpc_dictionary_dup_fd(reply, "stderr");
            int events = xpc_dictionary_dup_fd(reply, "events");
            if (!pid || pid > INT_MAX || !valid_pipe(input, O_WRONLY) || !valid_pipe(output, O_RDONLY)
                    || !valid_pipe(diagnostics, O_RDONLY) || !valid_pipe(events, O_RDONLY)) {
                if (input >= 0) close(input);
                if (output >= 0) close(output);
                if (diagnostics >= 0) close(diagnostics);
                if (events >= 0) close(events);
                [self retire];
                error = EPROTO;
            } else {
                self->_pid = (pid_t)pid;
                launch = (CateBrowserLaunch){self->_pid, input, output, diagnostics, events};
            }
        }
        if (error) [self retire];
        dispatch_async(worker(), ^{ callback(context, error, launch); });
    }];
}

- (void)wait:(CateBrowserExitCallback)callback context:(void *)context {
    if (_waitPending || !_pid) {
        int error = _waitPending ? EBUSY : ESRCH;
        dispatch_async(worker(), ^{ callback(context, error, (CateBrowserExit){-1, 0}); });
        return;
    }
    _waitPending = true;
    xpc_object_t request = xpc_dictionary_create(NULL, NULL, 0);
    xpc_dictionary_set_string(request, "op", "wait");
    [self exchange:request bounded:false complete:^(xpc_object_t reply, int error) {
        self->_waitPending = false;
        CateBrowserExit status = {-1, 0};
        if (!error) {
            xpc_object_t code = xpc_dictionary_get_value(reply, "exit-code");
            xpc_object_t signal = xpc_dictionary_get_value(reply, "signal");
            if (!code || xpc_get_type(code) != XPC_TYPE_INT64 ||
                !signal || xpc_get_type(signal) != XPC_TYPE_INT64) {
                error = EPROTO;
            } else {
                int64_t value = xpc_int64_get_value(code);
                int64_t cause = xpc_int64_get_value(signal);
                if ((value >= 0 && value <= 255 && cause == 0) ||
                    (value == -1 && cause > 0 && cause < NSIG)) {
                    status = (CateBrowserExit){(int)value, (int)cause};
                } else {
                    error = EPROTO;
                }
            }
            if (error) [self retire];
        }
        dispatch_async(worker(), ^{ callback(context, error, status); });
    }];
}

- (void)terminate:(CateBrowserStatusCallback)callback context:(void *)context {
    xpc_object_t request = xpc_dictionary_create(NULL, NULL, 0);
    xpc_dictionary_set_string(request, "op", "terminate");
    [self exchange:request bounded:true complete:^(xpc_object_t reply, int error) {
        (void)reply;
        dispatch_async(worker(), ^{ callback(context, error); });
    }];
}

- (void)receive:(uint64_t)sequence width:(uint32_t)width height:(uint32_t)height
       callback:(CateBrowserFrameCallback)callback context:(void *)context {
    int refusal = _closed ? ECANCELED : !_pid ? ESRCH : _receiving ? EBUSY :
        sequence <= _lastSequence || !width || width > MaxSide || !height || height > MaxSide
        ? EINVAL : 0;
    if (refusal) {
        dispatch_async(worker(), ^{ callback(context, refusal, (CateBrowserFrame){0}); });
        return;
    }
    _receiving = true;
    pid_t pid = _pid;
    mach_port_t endpoint = _endpoint;
    dispatch_async(worker(), ^{
        CateBrowserFrame received = {0};
        int status = receive_frame(endpoint, pid, sequence, width, height, &received);
        dispatch_async(self.queue, ^{
            self->_receiving = false;
            if (self->_closed || status) {
                if (received.surface) {
                    IOSurfaceDecrementUseCount(received.surface);
                    CFRelease(received.surface);
                }
                int error = self->_closed ? ECANCELED : status;
                [self retire];
                dispatch_async(worker(), ^{ callback(context, error, (CateBrowserFrame){0}); });
            } else {
                self->_lastSequence = sequence;
                dispatch_async(worker(), ^{ callback(context, 0, received); });
            }
        });
    });
}
@end

int cate_browser_broker_client_create(CateBrowserBrokerClient **client) {
    if (!client) return EINVAL;
    *client = NULL;
    @autoreleasepool {
        NSBundle *app = NSBundle.mainBundle;
        NSString *executable = nil;
        NSString *requirement = [app.bundleIdentifier isEqualToString:appID] ? broker_requirement()
            : cate_development_peer(app.bundleURL, [NSString stringWithUTF8String:brokerID],
                                    false, &executable);
        if (!requirement) return EACCES;
        int error = 0;
        BrowserBrokerClient *native = [[BrowserBrokerClient alloc] initWithRequirement:requirement
                                                                         executable:executable
                                                                              error:&error];
        if (!native) return error;
        *client = (__bridge_retained CateBrowserBrokerClient *)native;
        return 0;
    }
}

void cate_browser_broker_client_destroy(CateBrowserBrokerClient *client) {
    BrowserBrokerClient *native = (__bridge_transfer BrowserBrokerClient *)client;
    if (native) dispatch_async(native.queue, ^{ [native retire]; });
}

static bool valid_path(const char *path) {
    return path && path[0] == '/' && path[1] && [NSString stringWithUTF8String:path] != nil;
}

void cate_browser_broker_launch(CateBrowserBrokerClient *client, const char *profile,
                               const char *pdf_assets, const char *diagram_assets, bool surface_probe,
                               bool direct_network, uint16_t dial_port,
                               const uint8_t dial_token[CATE_BROWSER_DIAL_TOKEN_BYTES],
                               CateBrowserLaunchCallback callback, void *context) {
    BrowserBrokerClient *native = (__bridge BrowserBrokerClient *)client;
    @autoreleasepool {
        if (!callback) return;
        if (!native || !valid_path(profile) || (pdf_assets && !valid_path(pdf_assets)) ||
            (diagram_assets && !valid_path(diagram_assets)) ||
            (surface_probe ? !dial_port || !dial_token : dial_port || dial_token)) {
            dispatch_async(worker(), ^{ callback(context, EINVAL, (CateBrowserLaunch){0, -1, -1, -1, -1}); });
            return;
        }
        xpc_object_t request = xpc_dictionary_create(NULL, NULL, 0);
        xpc_dictionary_set_string(request, "op", "launch");
        xpc_dictionary_set_string(request, "profile", profile);
        if (pdf_assets) xpc_dictionary_set_string(request, "pdf-assets", pdf_assets);
        if (diagram_assets) xpc_dictionary_set_string(request, "diagram-assets", diagram_assets);
        xpc_dictionary_set_bool(request, "surface-probe", surface_probe);
        if (surface_probe) {
            xpc_dictionary_set_bool(request, "direct-network", direct_network);
            xpc_dictionary_set_uint64(request, "dial-port", dial_port);
            xpc_dictionary_set_data(request, "dial-token", dial_token, CATE_BROWSER_DIAL_TOKEN_BYTES);
        }
        dispatch_async(native.queue, ^{ [native launch:request callback:callback context:context]; });
    }
}

void cate_browser_broker_wait(CateBrowserBrokerClient *client,
                             CateBrowserExitCallback callback, void *context) {
    if (!callback) return;
    BrowserBrokerClient *native = (__bridge BrowserBrokerClient *)client;
    if (native) {
        dispatch_async(native.queue, ^{ [native wait:callback context:context]; });
    } else {
        dispatch_async(worker(), ^{ callback(context, EINVAL, (CateBrowserExit){-1, 0}); });
    }
}

void cate_browser_broker_terminate(CateBrowserBrokerClient *client,
                                  CateBrowserStatusCallback callback, void *context) {
    if (!callback) return;
    BrowserBrokerClient *native = (__bridge BrowserBrokerClient *)client;
    if (native) {
        dispatch_async(native.queue, ^{ [native terminate:callback context:context]; });
    } else {
        dispatch_async(worker(), ^{ callback(context, EINVAL); });
    }
}

void cate_browser_broker_receive_frame(CateBrowserBrokerClient *client, uint64_t sequence,
                                      uint32_t width, uint32_t height,
                                      CateBrowserFrameCallback callback, void *context) {
    if (!callback) return;
    BrowserBrokerClient *native = (__bridge BrowserBrokerClient *)client;
    if (native) {
        dispatch_async(native.queue, ^{
            [native receive:sequence width:width height:height callback:callback context:context];
        });
    } else {
        dispatch_async(worker(), ^{ callback(context, EINVAL, (CateBrowserFrame){0}); });
    }
}
