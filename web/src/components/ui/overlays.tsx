import { useEffect, useRef, useState, type ComponentProps, type ReactNode } from 'react'
import * as Modal from '@radix-ui/react-dialog'
import * as Menu from '@radix-ui/react-dropdown-menu'
import * as Pop from '@radix-ui/react-popover'
import * as Tip from '@radix-ui/react-tooltip'
import { CircleHelp, X } from 'lucide-react'
import { cn } from '@/lib/utils'
import { Button, IconButton } from './button'

export const Dialog = Modal.Root
export const DialogTrigger = Modal.Trigger
export const DialogTitle = Modal.Title
export const DialogClose = Modal.Close
export function DialogContent({ className, children, ...props }: ComponentProps<typeof Modal.Content>) {
  return <Modal.Portal>
    <Modal.Overlay className="fixed inset-0 z-50 bg-black/55 backdrop-blur-[3px]" />
    <Modal.Content aria-describedby={undefined} className={cn('fixed left-1/2 top-1/2 z-50 max-h-[92dvh] w-[calc(100%-1.5rem)] max-w-md -translate-x-1/2 -translate-y-1/2 space-y-5 overflow-y-auto rounded-xl border bg-card p-5 shadow-xl outline-none sm:p-6', className)} {...props}>
      {children}
      <Modal.Close asChild><IconButton title="关闭" className="absolute right-2 top-2"><X /></IconButton></Modal.Close>
    </Modal.Content>
  </Modal.Portal>
}
interface DialogProps {
  open: boolean; onClose: () => void; title: string; children: ReactNode; className?: string
}
export function Popup({ open, onClose, title, children, className }: DialogProps) {
  return <Dialog open={open} onOpenChange={next => !next && onClose()}>
    <DialogContent className={className}>
      <DialogTitle className="pr-8 text-lg font-semibold">{title}</DialogTitle>
      {children}
    </DialogContent>
  </Dialog>
}
export function Sheet({ open, onClose, title, children, className }: DialogProps) {
  return <Dialog open={open} onOpenChange={next => !next && onClose()}>
    <Modal.Portal>
      <Modal.Overlay className="fixed inset-0 z-50 bg-black/55" />
      <Modal.Content aria-describedby={undefined} className={cn('sheet inset-y-0 right-0 w-full max-w-sm', className)}>
        <div className="row justify-between px-5 py-3">
          <DialogTitle className="text-base font-semibold">{title}</DialogTitle>
          <Modal.Close asChild><IconButton title="关闭"><X className="size-5" /></IconButton></Modal.Close>
        </div>
        {children}
      </Modal.Content>
    </Modal.Portal>
  </Dialog>
}
export function Confirm({ onConfirm, confirm = '确认删除', pending, destructive = true, ...props }: DialogProps & {
  onConfirm: () => void; confirm?: string; pending?: boolean; destructive?: boolean
}) {
  return <Popup {...props}>
    <div className="space-y-4 leading-relaxed">{props.children}</div>
    <div className="dialog-footer">
      <Button variant="outline" onClick={props.onClose}>取消</Button>
      <Button variant={destructive ? 'destructive' : 'default'} disabled={pending} onClick={onConfirm}>{confirm}</Button>
    </div>
  </Popup>
}

const floating = 'z-[80] max-w-[92vw] rounded-lg border bg-popover text-popover-foreground shadow-lg'
export function DropdownMenu({ modal = false, ...props }: ComponentProps<typeof Menu.Root>) {
  return <Menu.Root modal={modal} {...props} />
}
export const DropdownMenuTrigger = Menu.Trigger
export function DropdownMenuContent({ className, ...props }: ComponentProps<typeof Menu.Content>) {
  return <Menu.Portal><Menu.Content align="end" sideOffset={6} className={cn(floating, 'min-w-40 p-1', className)} {...props} /></Menu.Portal>
}
export function DropdownMenuItem({ className, ...props }: ComponentProps<typeof Menu.Item>) {
  return <Menu.Item className={cn('flex min-h-9 cursor-pointer items-center gap-2 rounded-md px-2.5 text-sm outline-none data-[disabled]:opacity-50 data-[highlighted]:bg-secondary [&_svg]:size-4', className)} {...props} />
}
export const Popover = Pop.Root
export const PopoverTrigger = Pop.Trigger
export function PopoverContent({ className, ...props }: ComponentProps<typeof Pop.Content>) {
  return <Pop.Portal><Pop.Content sideOffset={6} className={cn(floating, 'p-3', className)} {...props} /></Pop.Portal>
}
export const TooltipProvider = Tip.Provider
export function Tooltip({ children, text }: { children: ReactNode; text: string }) {
  return <Tip.Root><Tip.Trigger asChild>{children}</Tip.Trigger><Tip.Portal>
    <Tip.Content side="right" sideOffset={8} className={cn(floating, 'px-2 py-1 text-xs')}>{text}</Tip.Content>
  </Tip.Portal></Tip.Root>
}
export function HelpTip({ children, label = '说明', className }: { children: ReactNode; label?: string; className?: string }) {
  const [open, setOpen] = useState(false)
  const timer = useRef<number>(0)
  function enter() {
    window.clearTimeout(timer.current)
    setOpen(true)
  }
  function leave() {
    window.clearTimeout(timer.current)
    timer.current = window.setTimeout(() => setOpen(false), 120)
  }
  useEffect(() => () => window.clearTimeout(timer.current), [])
  return <Pop.Root open={open} onOpenChange={setOpen} modal={false}>
    <Pop.Trigger asChild>
      <button
        type="button"
        aria-label={label}
        onPointerEnter={event => { if (event.pointerType === 'mouse') enter() }}
        onPointerLeave={event => { if (event.pointerType === 'mouse') leave() }}
        className={cn('inline-flex size-5 shrink-0 items-center justify-center rounded-full text-muted-foreground/75 transition-colors hover:bg-secondary hover:text-foreground', className)}
      ><CircleHelp className="size-3.5" /></button>
    </Pop.Trigger>
    <Pop.Portal>
      <Pop.Content
        side="top"
        align="start"
        sideOffset={6}
        onPointerEnter={event => { if (event.pointerType === 'mouse') enter() }}
        onPointerLeave={event => { if (event.pointerType === 'mouse') leave() }}
        className={cn(floating, 'max-w-72 p-3 text-xs leading-relaxed text-muted-foreground')}
      >{children}</Pop.Content>
    </Pop.Portal>
  </Pop.Root>
}
