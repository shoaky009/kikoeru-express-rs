import type { ComponentProps } from 'react'
import * as SeparatorPrimitive from '@radix-ui/react-separator'
import * as ScrollPrimitive from '@radix-ui/react-scroll-area'
import * as TabsPrimitive from '@radix-ui/react-tabs'
import { cn } from '@/lib/utils'

export function Badge({ className, ...props }: ComponentProps<'span'>) {
  return <span className={cn('inline-flex items-center gap-1 rounded-sm bg-secondary px-1.5 py-0.5 text-xs font-medium text-secondary-foreground', className)} {...props} />
}
export function Card({ className, ...props }: ComponentProps<'section'>) {
  return <section className={cn('panel', className)} {...props} />
}
export function Separator({ className, orientation = 'horizontal', ...props }: ComponentProps<typeof SeparatorPrimitive.Root>) {
  return <SeparatorPrimitive.Root orientation={orientation} className={cn('shrink-0 bg-border', orientation === 'horizontal' ? 'h-px w-full' : 'h-full w-px', className)} {...props} />
}
export function Skeleton({ className, ...props }: ComponentProps<'div'>) {
  return <div className={cn('animate-pulse rounded-md bg-muted', className)} {...props} />
}
export function Progress({ value, className, ...props }: ComponentProps<'progress'>) {
  return <progress value={value} max={100} className={cn('block h-1 w-full overflow-hidden rounded-full bg-secondary [&::-webkit-progress-bar]:bg-secondary [&::-webkit-progress-value]:bg-primary [&::-moz-progress-bar]:bg-primary', className)} {...props} />
}
export function ScrollArea({ className, children, ...props }: ComponentProps<typeof ScrollPrimitive.Root>) {
  return <ScrollPrimitive.Root className={cn('relative overflow-hidden', className)} {...props}>
    <ScrollPrimitive.Viewport className="size-full rounded-[inherit] [&>div]:!block">{children}</ScrollPrimitive.Viewport>
    <ScrollPrimitive.Scrollbar className="flex w-2 touch-none select-none p-0.5">
      <ScrollPrimitive.Thumb className="relative flex-1 rounded-full bg-input" />
    </ScrollPrimitive.Scrollbar>
  </ScrollPrimitive.Root>
}

export const Tabs = TabsPrimitive.Root
export function TabsList({ className, ...props }: ComponentProps<typeof TabsPrimitive.List>) {
  return <TabsPrimitive.List className={cn('flex flex-wrap gap-x-4 border-b sm:gap-x-6', className)} {...props} />
}
export function TabsTrigger({ className, ...props }: ComponentProps<typeof TabsPrimitive.Trigger>) {
  return <TabsPrimitive.Trigger className={cn('row border-b-2 border-transparent py-3 text-sm font-medium text-muted-foreground hover:text-foreground data-[state=active]:border-primary data-[state=active]:text-primary', className)} {...props} />
}
export function TabsContent({ className, ...props }: ComponentProps<typeof TabsPrimitive.Content>) {
  return <TabsPrimitive.Content className={cn('mt-5 outline-none', className)} {...props} />
}
