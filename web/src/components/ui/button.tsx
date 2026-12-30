import type { ComponentProps } from 'react'
import { Slot } from '@radix-ui/react-slot'
import { cva, type VariantProps } from 'class-variance-authority'
import { cn } from '@/lib/utils'

const buttonVariants = cva(
  'inline-flex shrink-0 items-center justify-center gap-2 rounded-md text-sm font-medium transition-colors disabled:pointer-events-none disabled:opacity-45 [&_svg:not([class*=size-])]:size-4',
  {
    variants: {
      variant: {
        default: 'bg-primary text-primary-foreground hover:bg-primary/85',
        outline: 'border bg-card hover:bg-secondary',
        secondary: 'bg-secondary text-secondary-foreground hover:bg-input',
        ghost: 'text-muted-foreground hover:text-foreground hover:bg-secondary',
        destructive: 'bg-destructive text-background hover:bg-destructive/85',
        accent: 'bg-accent text-accent-foreground hover:bg-primary/20',
      },
      size: {
        default: 'min-h-9 px-3.5 py-1.5', sm: 'min-h-8 px-2.5 text-xs',
        icon: 'size-9', 'icon-sm': 'size-8', lg: 'min-h-11 px-5',
      },
    },
    defaultVariants: { variant: 'default', size: 'default' },
  },
)
type Props = ComponentProps<'button'> & VariantProps<typeof buttonVariants> & { asChild?: boolean }
export function Button({ className, variant, size, asChild, type, ...props }: Props) {
  const Component = asChild ? Slot : 'button'
  return <Component type={asChild ? undefined : type ?? 'button'} className={cn(buttonVariants({ variant, size }), className)} {...props} />
}

export function IconButton({ title, ...props }: Props & { title: string }) {
  return <Button title={title} aria-label={title} variant="ghost" size="icon" {...props} />
}
