import { createRoot } from 'react-dom/client'
import { QueryClientProvider } from '@tanstack/react-query'
import { BrowserRouter } from 'react-router-dom'
import { client } from '@/lib/api'
import { TooltipProvider } from '@/components/ui'
import App from './App'
import './index.css'

createRoot(document.getElementById('root')!).render(
  <QueryClientProvider client={client}>
    <BrowserRouter><TooltipProvider delayDuration={350}><App /></TooltipProvider></BrowserRouter>
  </QueryClientProvider>,
)
