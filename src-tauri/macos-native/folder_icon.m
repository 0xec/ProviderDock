#import <Foundation/Foundation.h>
#import <AppKit/AppKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#include <stddef.h>

// 为指定文件夹合成「macOS 蓝色文件夹 + 应用图标徽章」自定义图标（类似 iA Writer）。
int pd_set_badged_folder_icon(
    const char *folder_path_utf8,
    const unsigned char *icon_png_bytes,
    size_t icon_png_len
) {
    if (!folder_path_utf8 || !icon_png_bytes || icon_png_len == 0) {
        return -1;
    }
    @autoreleasepool {
        @try {
            NSString *folderPath = [NSString stringWithUTF8String:folder_path_utf8];
            if (folderPath.length == 0) {
                return -2;
            }
            NSData *pngData = [NSData dataWithBytes:icon_png_bytes length:icon_png_len];
            NSImage *appIcon = [[NSImage alloc] initWithData:pngData];
            if (!appIcon) {
                return -3;
            }
            NSImage *folderIcon = [NSWorkspace.sharedWorkspace iconForContentType:UTTypeFolder];
            if (!folderIcon) {
                return -4;
            }

            const CGFloat canvasSize = 512.0;
            NSBitmapImageRep *rep = [[NSBitmapImageRep alloc]
                initWithBitmapDataPlanes:NULL
                              pixelsWide:(NSInteger)canvasSize
                              pixelsHigh:(NSInteger)canvasSize
                           bitsPerSample:8
                         samplesPerPixel:4
                                hasAlpha:YES
                                isPlanar:NO
                          colorSpaceName:NSCalibratedRGBColorSpace
                            bitmapFormat:0
                             bytesPerRow:0
                            bitsPerPixel:0];
            if (!rep) {
                return -5;
            }
            rep.size = NSMakeSize(canvasSize, canvasSize);

            NSGraphicsContext *ctx = [NSGraphicsContext graphicsContextWithBitmapImageRep:rep];
            if (!ctx) {
                return -6;
            }

            [NSGraphicsContext saveGraphicsState];
            [NSGraphicsContext setCurrentContext:ctx];

            [[NSColor clearColor] setFill];
            NSRectFill(NSMakeRect(0, 0, canvasSize, canvasSize));

            [folderIcon drawInRect:NSMakeRect(0, 0, canvasSize, canvasSize)
                          fromRect:NSZeroRect
                         operation:NSCompositingOperationSourceOver
                          fraction:1.0];

            NSShadow *shadow = [[NSShadow alloc] init];
            shadow.shadowColor = [[NSColor blackColor] colorWithAlphaComponent:0.22];
            shadow.shadowBlurRadius = 10.0;
            shadow.shadowOffset = NSMakeSize(0.0, -4.0);
            [shadow set];

            const CGFloat badgeSize = 236.0;
            const CGFloat badgeX = (canvasSize - badgeSize) * 0.5;
            const CGFloat badgeY = 108.0;
            [appIcon drawInRect:NSMakeRect(badgeX, badgeY, badgeSize, badgeSize)
                       fromRect:NSZeroRect
                      operation:NSCompositingOperationSourceOver
                       fraction:1.0];

            [ctx flushGraphics];
            [NSGraphicsContext restoreGraphicsState];

            NSImage *composite = [[NSImage alloc] initWithSize:NSMakeSize(canvasSize, canvasSize)];
            [composite addRepresentation:rep];

            BOOL ok = [NSWorkspace.sharedWorkspace setIcon:composite forFile:folderPath options:0];
            return ok ? 0 : -7;
        } @catch (NSException *exception) {
            (void)exception;
            return -8;
        }
    }
}
