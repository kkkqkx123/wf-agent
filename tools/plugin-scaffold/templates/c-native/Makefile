CC ?= cc
CFLAGS ?= -O2 -fPIC -Wall -Wextra
TARGET ?= {{SNAKE_ID}}.so

all: $(TARGET)

$(TARGET): plugin.c
	$(CC) $(CFLAGS) -shared -o $@ plugin.c

clean:
	rm -f $(TARGET)
