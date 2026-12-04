<?php

declare(strict_types=1);

namespace App\Controller;

use Symfony\Bundle\FrameworkBundle\Controller\AbstractController;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\Routing\Attribute\Route;
use Symfony\Contracts\Translation\TranslatorInterface;

#[Route('/blog', name: 'blog_')]
final class HomeController extends AbstractController
{
    #[Route('/list', name: 'list', methods: ['GET'])]
    public function index(TranslatorInterface $translator): Response
    {
        $url = $this->generateUrl('yaml_home');
        $redir = $this->redirectToRoute('blog_list');
        $badRoute = $this->redirectToRoute('unknown_symfony_route');
        $email = $this->getParameter('app.admin_email');
        $title = $translator->trans('nav.home');
        $badTrans = $translator->trans('nav.missing_key');
        $missingTpl = $this->render('home/missing.html.twig');
        return $this->render('home/index.html.twig');
    }

    #[Route('/show/{id}', name: 'show')]
    public function show(int $id): Response
    {
        return $this->render('home/index.html.twig');
    }
}
