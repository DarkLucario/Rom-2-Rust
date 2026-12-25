/* Not in the zip: online play. Nobody answers here. */
#pragma once
#include <stdint.h>
enum adhocctl_call_status { ADHOCCTL_CALL_SUCCESS, ADHOCCTL_CALL_ERROR, ADHOCCTL_CALL_WOULDBLOCK };
enum adhocctl_client_event {
	ADHOCCTL_CLIENT_EVENT_WOULD_BLOCK, ADHOCCTL_CLIENT_EVENT_ERROR, ADHOCCTL_CLIENT_EVENT_CONNECT, ADHOCCTL_CLIENT_EVENT_DISCONNECT,
	ADHOCCTL_CLIENT_EVENT_SCAN, ADHOCCTL_CLIENT_EVENT_SCAN_COMPLETE, ADHOCCTL_CLIENT_EVENT_CHAT, ADHOCCTL_CLIENT_EVENT_LEADER_MAC,
};
struct adhocctl_addr { uint32_t ip; uint16_t port; };
struct adhocctl_addr_v4 { uint32_t ip; uint16_t port; };
struct adhocctl_event_connect { char nickname[128]; char mac[6]; uint32_t id; };
struct adhocctl_event {
	adhocctl_client_event type;
	adhocctl_event_connect connect;
	struct { uint32_t id; } disconnect;
	struct { char group_name[8]; char leader_mac[6]; } scan;
	struct { char nickname[128]; char message[64]; } chat;
	struct { char mac[6]; } leader_mac;
};
inline void *create_adhocctl_v1_session_v4(const adhocctl_addr_v4 *, const adhocctl_addr_v4 *, const char *, const char *, const char *, bool, bool (*)(void *), void *) { return nullptr; }
inline void destroy_adhocctl_session(void *) {}
inline adhocctl_call_status adhocctl_ping(void *) { return ADHOCCTL_CALL_ERROR; }
inline adhocctl_call_status adhocctl_chat(void *, const char *) { return ADHOCCTL_CALL_ERROR; }
inline adhocctl_call_status adhocctl_connect(void *, const char *) { return ADHOCCTL_CALL_ERROR; }
inline adhocctl_call_status adhocctl_scan(void *) { return ADHOCCTL_CALL_ERROR; }
inline adhocctl_call_status adhocctl_disconnect(void *) { return ADHOCCTL_CALL_ERROR; }
inline void adhocctl_get_event(void *, adhocctl_event *event) { event->type = ADHOCCTL_CLIENT_EVENT_ERROR; }
