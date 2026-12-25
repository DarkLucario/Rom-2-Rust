/* Not in the zip: the server for online play. It never starts. */
#pragma once
namespace aemu_postoffice_server {
struct config { bool strict_mode; int num_threads; int port; bool enable_enet; };
enum class ServerPumpStatus { LISTEN_SOCK_DEAD };
inline void (*LOG)(const char *, ...);
struct Server {
	explicit Server(const config &) {}
	ServerPumpStatus pump() { return ServerPumpStatus::LISTEN_SOCK_DEAD; }
	void wait(int) {}
};
}
