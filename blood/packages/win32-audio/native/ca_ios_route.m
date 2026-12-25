/*
 * Clean-room MIT/Apache-2.0 iOS AVAudioSession route-change observer for win32_audio.
 *
 * Registers with `NSNotificationCenter` using `object:nil` so enabling hotplug
 * notifications never eagerly instantiates or activates `[AVAudioSession sharedInstance]`.
 * Compiles as a pure-C no-op on macOS and non-Apple platforms.
 */

#include "ca_internal.h"

#if defined(__APPLE__) && TARGET_OS_IOS

#import <AVFoundation/AVFoundation.h>
#import <Foundation/Foundation.h>
#include <pthread.h>

static pthread_mutex_t g_ca_route_mu = PTHREAD_MUTEX_INITIALIZER;
static void *g_ca_route_observer = NULL;

int32_t aspf_ca_ios_route_enable(uint32_t enable) {
    pthread_mutex_lock(&g_ca_route_mu);
    if (enable != 0u) {
        if (g_ca_route_observer != NULL) {
            pthread_mutex_unlock(&g_ca_route_mu);
            return ASPF_CA_OK;
        }
        @autoreleasepool {
            id<NSObject> obs = [[NSNotificationCenter defaultCenter]
                addObserverForName:AVAudioSessionRouteChangeNotification
                            object:nil
                             queue:nil
                        usingBlock:^(NSNotification *note) {
                            NSNumber *reasonNum = (note != nil && note.userInfo != nil)
                                ? note.userInfo[AVAudioSessionRouteChangeReasonKey]
                                : nil;
                            NSUInteger reason = (reasonNum != nil) ? [reasonNum unsignedIntegerValue] : 0u;
                            aspf_ca_push_event_rt(ASPF_CA_EVENT_DEVICES_CHANGED, 0u, 0u);
                            switch ((AVAudioSessionRouteChangeReason)reason) {
                                case AVAudioSessionRouteChangeReasonNewDeviceAvailable:
                                case AVAudioSessionRouteChangeReasonOldDeviceUnavailable:
                                case AVAudioSessionRouteChangeReasonCategoryChange:
                                case AVAudioSessionRouteChangeReasonOverride:
                                case AVAudioSessionRouteChangeReasonWakeFromSleep:
                                case AVAudioSessionRouteChangeReasonNoSuitableRouteForCategory:
                                case AVAudioSessionRouteChangeReasonRouteConfigurationChange:
                                    aspf_ca_push_event_rt(ASPF_CA_EVENT_DEFAULT_OUTPUT_CHANGED, 0u, 0u);
                                    aspf_ca_push_event_rt(ASPF_CA_EVENT_DEFAULT_INPUT_CHANGED, 0u, 0u);
                                    break;
                                default:
                                    break;
                            }
                        }];
            if (obs != nil) {
#if __has_feature(objc_arc)
                g_ca_route_observer = (__bridge_retained void *)obs;
#else
                g_ca_route_observer = (void *)[obs retain];
#endif
            }
        }
    } else if (g_ca_route_observer != NULL) {
        void *old_ptr = g_ca_route_observer;
        g_ca_route_observer = NULL;
        pthread_mutex_unlock(&g_ca_route_mu);
        @autoreleasepool {
#if __has_feature(objc_arc)
            id<NSObject> obs = (__bridge_transfer id<NSObject>)old_ptr;
            [[NSNotificationCenter defaultCenter] removeObserver:obs];
#else
            id<NSObject> obs = (id<NSObject>)old_ptr;
            [[NSNotificationCenter defaultCenter] removeObserver:obs];
            [obs release];
#endif
        }
        return ASPF_CA_OK;
    }
    pthread_mutex_unlock(&g_ca_route_mu);
    return ASPF_CA_OK;
}

#else

int32_t aspf_ca_ios_route_enable(uint32_t enable) {
    (void)enable;
    return ASPF_CA_OK;
}

#endif
