/* What the changed copies of Azahar's files use in place of the PC's clock, chance and network. */
#pragma once

#include <cryptopp/rng.h>
#include <cstddef>
#include <cstdint>
#include <ctime>

int64_t headlessNanoseconds();       /* since the console started */
time_t headlessTime();               /* the console's clock */
unsigned headlessSeed();             /* another number each time, but the same ones in every run */
void headlessNoNetwork();            /* sets the error of a PC without a network */

struct HeadlessRandom : CryptoPP::LC_RNG {
	HeadlessRandom() : LC_RNG(headlessSeed()) {}
};

inline int headlessBytes(unsigned char* to, int size) {
	HeadlessRandom().GenerateBlock(to, (size_t) size);
	return 1;
}

template <class... A> uintptr_t headlessSocket(A&&...) { headlessNoNetwork(); return ~(uintptr_t) 0; }
template <class... A> std::nullptr_t headlessNoHost(A&&...) { headlessNoNetwork(); return nullptr; }
template <class... A> int headlessNoAddress(A&&...) { return 11001; } /* WSAHOST_NOT_FOUND */
template <class A, class B, class Error> bool headlessNoRequest(A&&, B&&, Error& error) { error = Error::Connection; return false; }
