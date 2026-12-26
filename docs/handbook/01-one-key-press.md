# 1. One key press: the whole terminal at a glance

VTS1176 is a terminal: a screen and a keyboard for a computer that is somewhere else. It runs on a Raspberry Pi 1 Model B with no operating system underneath. When you press a key, this program alone is responsible for everything that follows, from the electrical answer of the keyboard to the light on the screen. This chapter follows one key press all the way, so that every later chapter has a place on your map.

**You need:** nothing but experience as a programmer. **Code:** [`crates/vts-kernel/src/mainloop.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/mainloop.rs).

## The question

You are logged in to a remote host. You press the key **A**. A moment later the letter `a` stands on the screen. What happened in between, and which program did it?

## The idea

The surprise comes first: **the terminal does not draw the letter you typed.** It sends the letter to the host. The host decides what to do with it. Normally it sends the same letter back, which is called an *echo*. Only then does the terminal draw it. When you type a password at a prompt of the host, the host sends no echo, and so nothing appears.

A terminal is therefore two pipelines that meet only at the host:

- **outward:** key, characters, encryption, network;
- **inward:** network, decryption, commands and text, pixels.

The next diagram shows both. Start at the keyboard, follow the arrows to the host, and from there to the display.

```mermaid
flowchart TB
  subgraph out["Outward"]
    direction LR
    kb["USB keyboard"] --> usb1["USB driver"] --> keys["Layout and<br/>key encoding"] --> ssh1["SSH:<br/>encrypt"] --> tcp1["TCP/IP"]
  end
  subgraph inw["Inward"]
    direction LR
    tcp2["TCP/IP"] --> ssh2["SSH:<br/>decrypt"] --> parser["Escape sequence<br/>parser"] --> grid["Grid of cells"] --> render["Renderer"] --> fb["Framebuffer<br/>and HDMI"]
  end
  out --> host["Remote host"]
  host --> inw
```

On a laptop, most of these boxes belong to somebody else. The operating system has the USB driver and the TCP/IP code, an SSH client does the encryption, and a terminal program draws. Here all the boxes are in one program of about 1.2 MB, the file `kernel.img`. There is nothing below it that could be asked for help: no processes, no threads, no files, no `sleep`, no `malloc`. Whatever the terminal needs, this repository contains.

## The key press in ten steps

Do not try to remember the details. Each step names the chapter that explains it.

| Step | What happens | Chapter |
| --- | --- | --- |
| 1 | A USB keyboard never speaks first. The terminal asks it again and again whether anything has changed. This time the answer is a *report* of 8 bytes that says "the key with number 4 is down". | [15](15-usb.md), [16](16-usb-host-driver.md) |
| 2 | The USB controller, a piece of hardware, writes the report into memory by itself. Then it raises an *interrupt*, a signal that makes the processor run a short function at once. | [8](08-interrupts-and-time.md), [15b](15b-usb-controller.md) |
| 3 | The program compares the report with the last one and derives an event: key 4 was pressed. The event waits in a queue. | [17](17-keyboard.md) |
| 4 | In the next turn of the main loop, the active keyboard layout turns key 4 into a character: `a` on an English layout, `ф` on a Ukrainian one. The character becomes bytes. | [17](17-keyboard.md) |
| 5 | The SSH client puts the bytes into a packet and encrypts it. | [21](21-cryptography.md), [22](22-ssh.md) |
| 6 | The TCP/IP code cuts the encrypted stream into network packets. They leave through the Ethernet chip. On this board that chip is itself a USB device, so the letter leaves on the bus on which it came. | [16b](16b-ethernet-over-usb.md), [20](20-ethernet-to-tcp.md), [20b](20b-tcp.md) |
| 7 | The host echoes the letter. A packet comes back the same way and is decrypted. | [20](20-ethernet-to-tcp.md), [22](22-ssh.md) |
| 8 | The parser looks at the decrypted bytes. Some are commands, such as "from now on in red". This one is a plain letter. | [13](13-escape-sequences-and-grid.md) |
| 9 | The letter is stored in a *cell* of a grid, at the position of the cursor. | [13](13-escape-sequences-and-grid.md) |
| 10 | The renderer notices that the cell has changed, looks up the picture of the letter in the font, and writes its pixels into the *framebuffer*. This is a region of memory that the graphics part of the chip sends to the display over and over. | [12](12-framebuffer.md), [12b](12b-fonts.md), [14](14-renderer.md) |

The other chapters explain what makes these ten steps possible: how a processor that has only just received power gets to the point where Rust code can run, how memory is arranged, how faults are caught, how settings are read from a card, and how all this is tested on a computer that is not a Raspberry Pi.

## The loop that does it all

One processor core has to do the ten steps, and it also has to answer the network, blink the cursor and notice a pulled cable. There are no threads that could share the work. Instead, one endless loop gives every part a short turn. Here is the loop, complete:

[`crates/vts-kernel/src/mainloop.rs`, lines 429 to 445](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/mainloop.rs#L429-L445)

```rust
    loop {
        let start = main.begin();
        main.keyboard(start, &mut picture);
        main.switch_screen(start);
        main.render(start, &mut picture);
        main.parser();
        main.network();
        main.card();
        if let Some(text) = main.setup.take_settings() {
            picture = main.use_settings(&text, picture);
        }
        main.menu(&mut picture);
        // USB, the sixth phase, has its turn while the loop sleeps.
        main.timers(&mut picture);
        main.log_events();
        main.sleep(start);
    }
```

You can read this without knowing Rust. What to notice:

- `loop` repeats for ever. There is no way out of it, because there is nothing to return to.
- Most lines are one *phase* each; the others are small steps between them. Each does a limited amount of work and comes back. If one did not come back, the keyboard, the screen and the network would all stop.
- One turn is called a *frame* and lasts 16 ms, so there are about 60 in a second. The work seldom fills a frame. `sleep` waits for the rest of it, and serves USB and network meanwhile.
- The keyboard comes first, and the network only after drawing and the parser. That order is a promise: whatever the network does, your keys are read first.
- `&mut picture` hands a phase the right to change the picture, for the length of that call. Rust makes this visible at the call. [Chapter 4](04-rust-to-read.md) explains why that matters.

[Chapter 11](11-main-loop.md) takes this loop apart.

## Three thoughts that explain most of the design

**Nothing may wait for long.** In an ordinary program you call `read()` and it returns when there is data. Here, a function that waited would stop the whole machine. So in the main loop every driver works in small steps: "do what is possible now, and tell me whether you are finished". You will meet this pattern in the USB driver, the SD card, the network and SSH.

**Everything has a limit.** The host may send endless output, a device may send nonsense, a cable may be pulled at any moment. Every queue has a fixed size and a rule for what happens when it is full, and every phase that does heavy work has a time budget. The terminal may become slower, but it must not stop.

**What can be tested on a desk is kept apart from the hardware.** Only one crate, `vts-kernel`, touches the board. (A *crate* is Rust's word for a library or program that is compiled as one unit.) The logic of USB, the file system, the terminal and the SSH session is in other crates, which run just as well on a Mac. Their tests need no board. [Chapter 2](02-code-map.md) shows the borders.

## Common misreadings

**"There must be a small Linux somewhere."** There is none. The only foreign code that runs before ours is the firmware of the Raspberry Pi, which runs on the graphics processor, loads `kernel.img` and starts the ARM processor. It also goes on serving a few requests, for example for a framebuffer. [Chapter 6](06-power-on.md) and [chapter 7](07-memory-and-caches.md) say more.

**"Kernel means the core of an operating system."** The name `vts-kernel` comes from the file name that the firmware looks for. This kernel has no programs to manage. It is the application.

**"Rust makes it safe, so nothing can go wrong."** Rust rules out large classes of mistakes, and the project uses that with care. But a program without a system must also do things that no compiler can check, such as writing to an address that is in truth a switch of a device. The places where this really happens are marked with the word `unsafe`. Much of this handbook is about how they are kept few and small.

## Summary

- The terminal sends what you type and draws what the host sends. The echo is the host's work.
- One program contains everything from the USB driver to the font.
- A single loop with frames of 16 ms gives each part a short turn, and the keyboard comes first.
- Nothing waits for long, everything has a limit, and only one crate knows the hardware.

## Try it

You can watch these ten steps without a board, in an emulator: see the [labs](labs/README.md).

1. You pull the network cable and type `ls`. What appears on the screen, and why?
2. Why is the keyboard phase before the phase that draws?

<details>
<summary>Answers</summary>

1. Not the letters `ls`. The letters would appear only as an echo from the host, and the host cannot be reached. The typed bytes wait in a buffer of limited size until the connection works again or is given up.
2. When there is more work than time, the later phases get less. Keys are few and small, and a person notices at once when they are late. So they go first.

</details>

Next: [the crates and their borders](02-code-map.md).
