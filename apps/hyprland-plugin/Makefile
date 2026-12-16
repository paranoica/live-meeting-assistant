CXX ?= g++
CXXFLAGS ?= -O2 -g
CXXFLAGS += -shared -fPIC -std=c++2b -Wall -Wextra -Wno-unused-parameter -Wno-missing-field-initializers -Wno-narrowing
PKGS = hyprland pixman-1 libdrm libinput libudev wayland-server xkbcommon
INCLUDES = $(shell pkg-config --cflags $(PKGS))

ifeq ($(findstring clang,$(shell $(CXX) --version)),)
    EXTRA_FLAGS = --no-gnu-unique
endif

SRC = src/main.cpp
TARGET = sidepanel-stealth.so

all: $(TARGET)

$(TARGET): $(SRC)
	$(CXX) $(CXXFLAGS) $(EXTRA_FLAGS) $(INCLUDES) $(SRC) -o $@ $(LDFLAGS)

clean:
	rm -f $(TARGET)

.PHONY: all clean
