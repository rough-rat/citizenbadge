# Citizenbadge

![test](img/badge.png)

This design turned out suprisingly complicated, i did not have time to finish the firmware for the congress. 

There are 2 buttons on the back.

Press the power button for ~1s to turn the badge on or off (it turns off automatically after 5h)

Short-pressing the power button cycles between modes.

Pressing the "+" button shows some additional info in some modes.

![alt text](img/buttons.png)

In the process, i contributed some to the CH58x rust ecosystem

https://vcc.earth/posts/ch58x-ecosystem/

The OLED + lens turned out to work pretty nice, though it's very easy to make the lens dirty.

![test](img/lens.webp)


The badge can completely turn off the power draw, it's a good reference design for lipo-powered gadgets.

Bluetooth works fine, has a good range.

The electronics does everything correctly, and still costs less than 5usd/piece (excluding front board, OLED, lens and battery, complete bom is around 10usd/piece)

![test](img/badges.png)
#
You can see the bringup process here:
https://www.patreon.com/RoughRat/posts/40c3-badge-part-179549020


![work in progress assembly](img/assembly.png)