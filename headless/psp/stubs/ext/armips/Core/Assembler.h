/* Not in the zip: the assembler of the debugger. Only the names of labels are needed to compile. */
#pragma once
#include <stdint.h>
#include <string>
struct Identifier { explicit Identifier(std::string s = "") : name(std::move(s)) {} std::string name; };
struct LabelDefinition { Identifier name; int64_t value; };
